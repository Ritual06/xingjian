use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const SEARCH_WORKER_COUNT: usize = 2;
const SEARCH_QUEUE_CAPACITY: usize = 32;
const MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;

type BlockingJob = Box<dyn FnOnce() + Send + 'static>;

struct SearchWorkerPool {
    sender: SyncSender<BlockingJob>,
}

impl SearchWorkerPool {
    fn with_limits(worker_count: usize, queue_capacity: usize) -> Self {
        let (sender, receiver) = mpsc::sync_channel::<BlockingJob>(queue_capacity);
        let receiver = Arc::new(Mutex::new(receiver));
        for index in 0..worker_count {
            let receiver = Arc::clone(&receiver);
            thread::Builder::new()
                .name(format!("qdc-search-io-{index}"))
                .spawn(move || loop {
                    let job = match receiver.lock() {
                        Ok(guard) => guard.recv(),
                        Err(_) => return,
                    };
                    match job {
                        Ok(job) => job(),
                        Err(_) => return,
                    }
                })
                .expect("创建固定搜索 I/O worker 失败");
        }
        SearchWorkerPool { sender }
    }

    fn global() -> &'static Self {
        static POOL: OnceLock<SearchWorkerPool> = OnceLock::new();
        POOL.get_or_init(|| Self::with_limits(SEARCH_WORKER_COUNT, SEARCH_QUEUE_CAPACITY))
    }

    /// 提交任务并返回回执；回执只在 worker 真正取到任务时置位。
    fn submit_tracked(&self, job: BlockingJob) -> Result<JobTicket, SearchError> {
        let started = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&started);
        self.sender
            .try_send(Box::new(move || {
                flag.store(true, Ordering::Release);
                job();
            }))
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => SearchError::WorkerBusy,
                mpsc::TrySendError::Disconnected(_) => SearchError::WorkerUnavailable,
            })?;
        Ok(JobTicket { started })
    }

    /// 只要结果不要回执的便捷形式（目前仅单测用来铺满队列）。
    #[cfg(test)]
    fn submit(&self, job: BlockingJob) -> Result<(), SearchError> {
        self.submit_tracked(job).map(|_| ())
    }
}

/// 搜索适配器返回的明确故障类别。UI 仍展示可读消息，调用方可按类别区分故障和零命中。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SearchError {
    #[error("未找到 es.exe：请安装 Everything 并在设置中填写 CLI 路径")]
    Unavailable,
    #[error("Everything 客户端未运行或 IPC 不可用（退出码 8）。请启动 Everything 主程序")]
    ClientUnavailable,
    #[error("Everything 查询或 IPC 回复失败（退出码 {code}）：{detail}")]
    IpcQueryFailed { code: i32, detail: String },
    #[error("搜索超过统一截止时间；尚未完成的系统文件 I/O 不可强制取消")]
    Timeout,
    #[error("es.exe 超过统一截止时间，已终止并回收直接子进程")]
    ProcessTimeout,
    #[error("搜索输入无效：{0}")]
    InvalidInput(String),
    #[error("搜索 I/O worker 队列已满，本次未执行；请稍后重试")]
    WorkerBusy,
    #[error("搜索在队列里等到截止时间仍没轮到（可能有两个搜索正卡在离线盘或网络盘上）；稍后重试，或断开不可用的网络盘后再试")]
    WorkerQueuedTimeout,
    #[error("搜索 I/O worker 不可用")]
    WorkerUnavailable,
    #[error("es.exe 启动失败：{0}")]
    Spawn(String),
    #[error("等待或回收 es.exe 失败：{0}")]
    Process(String),
    #[error("es.exe {stream} 输出超过 {limit} 字节上限，已终止并回收")]
    OutputLimit { stream: &'static str, limit: usize },
    #[error("es.exe 返回的候选数超过本次请求上限 {limit}，结果未接纳")]
    CandidateLimit { limit: usize },
}

/// 将阻塞任务交给固定大小、固定队列的搜索 I/O pool。队列满时立即失败，不追加 worker。
pub fn submit_blocking(job: impl FnOnce() + Send + 'static) -> Result<(), SearchError> {
    submit_blocking_tracked(job).map(|_| ())
}

/// 提交任务并拿到「是否真的开工」的回执。
///
/// 为什么需要：队列里的请求和已经开工的请求，到期时对用户是两件完全不同的事——
/// 前者说明前面两个 worker 卡在离线盘/网络盘的元数据调用上（不可取消），
/// 后者说明这次搜索自己跑慢了。把两者都报成"超时"，用户无从知道该等还是该拔盘。
pub fn submit_blocking_tracked(
    job: impl FnOnce() + Send + 'static,
) -> Result<JobTicket, SearchError> {
    SearchWorkerPool::global().submit_tracked(Box::new(job))
}

/// 任务回执：worker 真正取到任务后 `started()` 变 true。
#[derive(Debug, Clone)]
pub struct JobTicket {
    started: Arc<AtomicBool>,
}

impl JobTicket {
    pub fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
}

/// Everything CLI 适配器。
/// es.exe 只负责返回路径，修改时间与类型由文件系统补全，避免伪造元数据。

/// deadline 覆盖配置路径、常见安装位置与 PATH 搜索。单次 `is_file()` 本身不可取消；
/// 调用方通过异步 deadline 返回，阻塞检查仍占用这个固定 pool worker。
pub fn resolve_es_until(configured: &str, deadline: Instant) -> Result<Option<PathBuf>, SearchError> {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if Instant::now() >= deadline {
            return Err(SearchError::Timeout);
        }
        if p.is_file() {
            return Ok(Some(p));
        }
    }

    // 常见安装位置：官方 CLI 包、随 Everything 安装目录、用户级工具目录
    let mut candidates: Vec<PathBuf> = vec![
        PathBuf::from(r"C:\Program Files\Everything\es.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Everything\es.exe"),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join(r"Programs\EverythingCLI\es.exe"));
    }
    for candidate in candidates {
        if Instant::now() >= deadline {
            return Err(SearchError::Timeout);
        }
        if candidate.is_file() {
            return Ok(Some(candidate));
        }
    }

    let Some(path) = std::env::var_os("PATH") else {
        return Ok(None);
    };
    for dir in std::env::split_paths(&path) {
        if Instant::now() >= deadline {
            return Err(SearchError::Timeout);
        }
        let candidate = dir.join("es.exe");
        if candidate.is_file() {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

/// 把查询拆成多个搜索词。
///
/// **实测约束**：es.exe 把每个 argv 当成一个独立搜索词（彼此 AND），
/// 而单个参数内部的空格是字面量——`es -n 3 "会议纪要 ext:txt"` 返回 0 条，
/// `es -n 3 会议纪要 ext:txt` 才会命中。所以查询必须自己分词后逐个传入。
///
/// 引号：`"..."` 形式在命令行里实测同样返回 0 条（Everything 会把引号当字符），
/// 因此这里直接丢弃引号、按空格拆分，等价于 GUI 里的 AND 语义。
/// 代价是暂不支持「精确短语」搜索（例如文件名本身含空格）；需要时再评估
/// `wfn:`/`exact:` 等参数形式，不在这里猜。
pub fn split_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|t| t.trim_matches('"').trim())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// 把搜索词降级成**纯查询数据**，保证它不会落进 es.exe 的选项域。
///
/// 2026-11-04 在 ES 1.1.0.27 上实测（Everything 客户端在运行）：
///
/// | argv | 结果 |
/// | --- | --- |
/// | `-zzprobe.txt`（真实存在的文件） | `Error 6: Unknown switch`，**没有搜索** |
/// | `"-zzprobe.txt"`（带字面引号） | 0 条，引号被当成字符 |
/// | `^-zzprobe.txt` | 0 条 |
/// | `--` 作为分隔符 | `Error 6: Unknown switch`，本版本不支持 `--` |
/// | `\-zzprobe.txt` | **命中夹具文件** |
///
/// 所以：选项前缀（`-` / `/`，帮助里写明「Switches can also start with a /」）
/// 一律用 Everything 的 `\` 转义；已经带 `\` 的保持原样，不重复加。
/// 这样即使用户或模型输入 `-exit`、`-save-settings`、`/ad`，也只会被当作
/// 关键词去搜，不会被解释成控制命令。
pub fn escape_term(term: &str) -> String {
    if term.starts_with('\\') {
        return term.to_string();
    }
    if term.starts_with('-') || term.starts_with('/') {
        return format!("\\{term}");
    }
    term.to_string()
}

/// argv 构造的唯一入口：固定应用选项在前，隔离后的查询词在后。
///
/// 选项只由本函数产生，调用方（含模型参数）无法插入新选项；
/// 单元测试直接断言 argv，不需要真的执行 es.exe。
pub fn build_args(terms: &[String], limit: usize) -> Vec<String> {
    let mut args = vec!["-n".to_string(), limit.to_string()];
    args.extend(terms.iter().map(|t| escape_term(t)));
    args
}

/// 找文件抽屉里「文件」那一路的固定选项。
///
/// 2026-11-16 实测：不带属性筛选时 es.exe 按名称排序且**文件夹恒在前**，
/// 「报告」「pdf」「实验」三个词各取 20 条全是文件夹，用户看到的就是「只能找文件夹」。
/// 所以文件单独查（`/a-d`），按修改时间新的在前；临时目录与「最近使用」里的 .lnk 不是用户要找的东西，排除。
const RANKED_FILE_OPTS: [&str; 6] = ["-sort", "date-modified", "-sort-descending", "/a-d", r"!\AppData\Local\Temp\", "!ext:lnk"];
/// 文件之后最多补几个文件夹
pub const RANKED_FOLDER_SLOTS: usize = 3;

/// 分路查询的 argv：`files=true` 只要文件（新的在前），否则只要文件夹。选项同样只由这里产生。
pub fn build_ranked_args(terms: &[String], limit: usize, files: bool) -> Vec<String> {
    let mut args = vec!["-n".to_string(), limit.to_string()];
    if files {
        args.extend(RANKED_FILE_OPTS.iter().map(|s| s.to_string()));
    } else {
        args.push("/ad".to_string());
    }
    args.extend(terms.iter().map(|t| escape_term(t)));
    args
}

/// 文件夹能占几个位置：默认 `RANKED_FOLDER_SLOTS` 个；文件不够填满时，空出来的位置也给文件夹。
pub fn folder_slots(file_count: usize, limit: usize) -> usize {
    RANKED_FOLDER_SLOTS.max(limit.saturating_sub(file_count)).min(limit)
}

/// 文件在前、文件夹在后的合并，总数不超过 `limit`；文件夹多占的位置从文件末尾（最旧的）让出。
pub fn merge_ranked(mut files: Vec<PathBuf>, folders: Vec<PathBuf>, limit: usize) -> Vec<PathBuf> {
    let folders: Vec<PathBuf> = folders.into_iter().take(folder_slots(files.len(), limit)).collect();
    files.truncate(limit - folders.len());
    files.extend(folders);
    files
}

/// 找文件抽屉用：先查文件，再补文件夹。文件那一路失败才算失败；文件夹那一路失败只少几条。
pub fn search_ranked(
    es: &Path,
    terms: &[String],
    limit: usize,
    deadline: Instant,
) -> Result<Vec<PathBuf>, SearchError> {
    let files = run_es(es, terms, build_ranked_args(terms, limit, true), limit, deadline)?;
    let folder_cap = folder_slots(files.len(), limit);
    if folder_cap == 0 {
        return Ok(files);
    }
    let folders = run_es(es, terms, build_ranked_args(terms, folder_cap, false), folder_cap, deadline)
        .unwrap_or_default();
    Ok(merge_ranked(files, folders, limit))
}

pub fn search(
    es: &Path,
    terms: &[String],
    limit: usize,
    deadline: Instant,
) -> Result<Vec<PathBuf>, SearchError> {
    run_es(es, terms, build_args(terms, limit), limit, deadline)
}

fn run_es(
    es: &Path,
    terms: &[String],
    args: Vec<String>,
    limit: usize,
    deadline: Instant,
) -> Result<Vec<PathBuf>, SearchError> {
    if terms.is_empty() {
        return Err(SearchError::InvalidInput("搜索关键词为空".into()));
    }

    if Instant::now() >= deadline {
        return Err(SearchError::Timeout);
    }

    let mut cmd = Command::new(es);
    // 选项与查询的边界只由 build_args / build_ranked_args 决定，不做 shell 拼接
    cmd.args(args);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW，避免闪黑色控制台
    }

    let (stdout, stderr, status) = run_command_until(cmd, deadline)?;
    if Instant::now() >= deadline {
        return Err(SearchError::Timeout);
    }
    let stdout = decode_console(stdout);
    let stderr = decode_console(stderr);

    if !status.success() {
        return Err(error_for_exit(status, &stderr));
    }

    let paths = parse_paths(&stdout);
    if paths.len() > limit {
        return Err(SearchError::CandidateLimit { limit });
    }
    Ok(paths)
}

fn error_for_exit(status: ExitStatus, stderr: &str) -> SearchError {
    let detail = stderr.trim().to_string();
    match status.code() {
        Some(8) => SearchError::ClientUnavailable,
        Some(code) => SearchError::IpcQueryFailed { code, detail },
        None => SearchError::IpcQueryFailed {
            code: -1,
            detail: "es.exe 被系统结束（拿不到退出码）".into(),
        },
    }
}

fn run_command_until(
    mut command: Command,
    deadline: Instant,
) -> Result<(Vec<u8>, Vec<u8>, ExitStatus), SearchError> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| SearchError::Spawn(error.to_string()))?;

    // 两个 reader 都只保留 limit+1 字节；超限就关闭本端管道并通知控制线程终止进程。
    let Some(stdout_pipe) = child.stdout.take() else {
        let _ = terminate_and_reap(&mut child);
        return Err(SearchError::Process("stdout 管道未创建".into()));
    };
    let (stdout_thread, stdout_overflow) = match spawn_bounded_reader(stdout_pipe, MAX_STDOUT_BYTES) {
        Ok(reader) => reader,
        Err(error) => {
            let _ = terminate_and_reap(&mut child);
            return Err(SearchError::Process(error.to_string()));
        }
    };
    let Some(stderr_pipe) = child.stderr.take() else {
        let _ = terminate_and_reap(&mut child);
        let _ = stdout_thread.join();
        return Err(SearchError::Process("stderr 管道未创建".into()));
    };
    let (stderr_thread, stderr_overflow) = match spawn_bounded_reader(stderr_pipe, MAX_STDERR_BYTES) {
        Ok(reader) => reader,
        Err(error) => {
            let _ = terminate_and_reap(&mut child);
            let _ = stdout_thread.join();
            return Err(SearchError::Process(error.to_string()));
        }
    };

    let status = loop {
        if stdout_overflow.load(Ordering::Acquire) {
            abort_child_and_join_readers(&mut child, stdout_thread, stderr_thread)?;
            return Err(SearchError::OutputLimit {
                stream: "stdout",
                limit: MAX_STDOUT_BYTES,
            });
        }
        if stderr_overflow.load(Ordering::Acquire) {
            abort_child_and_join_readers(&mut child, stdout_thread, stderr_thread)?;
            return Err(SearchError::OutputLimit {
                stream: "stderr",
                limit: MAX_STDERR_BYTES,
            });
        }
        if Instant::now() >= deadline {
            abort_child_and_join_readers(&mut child, stdout_thread, stderr_thread)?;
            return Err(SearchError::ProcessTimeout);
        }

        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                abort_child_and_join_readers(&mut child, stdout_thread, stderr_thread)?;
                return Err(SearchError::Process(error.to_string()));
            }
        }
    };

    // 目标是官方 es.exe。若第三方后代继承了管道，reader join 也可能被拖住；该情形会
    // 占住固定 worker，不会增开线程。调用方的异步 deadline 仍按时返回并标记 timeout。
    let stdout = stdout_thread
        .join()
        .map_err(|_| SearchError::Process("stdout reader 异常退出".into()))?
        .map_err(|error| SearchError::Process(format!("读取 stdout 失败：{error}")))?;
    let stderr = stderr_thread
        .join()
        .map_err(|_| SearchError::Process("stderr reader 异常退出".into()))?
        .map_err(|error| SearchError::Process(format!("读取 stderr 失败：{error}")))?;
    // 进程可能先退出、reader 随后才发现超限；join 后必须做第二次检查，
    // 否则 fast-exit 子进程会绕过 stdout/stderr 上限。
    if stdout_overflow.load(Ordering::Acquire) {
        return Err(SearchError::OutputLimit {
            stream: "stdout",
            limit: MAX_STDOUT_BYTES,
        });
    }
    if stderr_overflow.load(Ordering::Acquire) {
        return Err(SearchError::OutputLimit {
            stream: "stderr",
            limit: MAX_STDERR_BYTES,
        });
    }
    Ok((stdout, stderr, status))
}

fn abort_child_and_join_readers(
    child: &mut Child,
    stdout: JoinHandle<std::io::Result<Vec<u8>>>,
    stderr: JoinHandle<std::io::Result<Vec<u8>>>,
) -> Result<(), SearchError> {
    let reaped = terminate_and_reap(child);
    reaped?;
    stdout
        .join()
        .map_err(|_| SearchError::Process("stdout reader 异常退出".into()))?
        .map_err(|error| SearchError::Process(format!("读取 stdout 失败：{error}")))?;
    stderr
        .join()
        .map_err(|_| SearchError::Process("stderr reader 异常退出".into()))?
        .map_err(|error| SearchError::Process(format!("读取 stderr 失败：{error}")))?;
    Ok(())
}

fn spawn_bounded_reader<R: Read + Send + 'static>(
    pipe: R,
    limit: usize,
) -> std::io::Result<(JoinHandle<std::io::Result<Vec<u8>>>, Arc<AtomicBool>)> {
    let overflow = Arc::new(AtomicBool::new(false));
    let overflow_for_thread = Arc::clone(&overflow);
    let handle = thread::Builder::new()
        .name("qdc-search-pipe-reader".into())
        .spawn(move || {
            let mut output = Vec::with_capacity(limit.min(64 * 1024));
            let mut limited = pipe.take(limit as u64 + 1);
            limited.read_to_end(&mut output)?;
            if output.len() > limit {
                output.truncate(limit);
                overflow_for_thread.store(true, Ordering::Release);
            }
            Ok(output)
        })?;
    Ok((handle, overflow))
}

fn terminate_and_reap(child: &mut Child) -> Result<(), SearchError> {
    match child.try_wait() {
        Ok(Some(_)) => {}
        Ok(None) => {
            if let Err(kill_error) = child.kill() {
                if child.try_wait().ok().flatten().is_none() {
                    return Err(SearchError::Process(format!(
                        "无法终止 es.exe：{kill_error}"
                    )));
                }
            }
        }
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SearchError::Process(error.to_string()));
        }
    }
    child
        .wait()
        .map(|_| ())
        .map_err(|error| SearchError::Process(error.to_string()))
}

/// es.exe 的退出码是判断故障类型的**主要**依据（实测）：
/// 0 成功；8 = 找不到 Everything 的 IPC 窗口，即客户端没在运行。
/// 错误文本只写到 stderr，stdout 为空——因此不能靠 stdout 判断成败。
pub fn explain_exit(code: Option<i32>, stderr: &str) -> String {
    let detail = stderr.trim();
    match code {
        Some(8) => "Everything 客户端未运行（es.exe 退出码 8：找不到 IPC 窗口）。\
                    请启动 Everything 主程序；只装服务是不够的"
            .to_string(),
        Some(6) => "es.exe 不认识某个选项（退出码 6）。\
                    这通常表示本程序的参数构造有误，而不是用户输入的问题；\
                    请把本次 argv 提供给维护者"
            .to_string(),
        Some(7) => "Everything 查询发送失败或 IPC 回复无效（es.exe 退出码 7）。\
                    请确认客户端仍在运行且版本匹配；该退出码本身不能证明是权限问题"
            .to_string(),
        Some(0) => format!("Everything 返回错误：{detail}"),
        Some(other) => {
            if detail.is_empty() {
                format!("Everything 退出码 {other}")
            } else {
                format!("Everything 退出码 {other}：{detail}")
            }
        }
        None => "Everything 被系统结束（拿不到退出码）".to_string(),
    }
}

/// 只接受绝对路径。
/// 实测 es.exe 出错时输出形如 `Error 8: ...`，万一将来某个版本把错误写进 stdout，
/// 这里也能挡住——把错误文本当成文件路径是整个链路最难查的假成功。
///
/// 首字节的 UTF-8 BOM 必须先剥掉：留着会让第一行看起来不是绝对路径，
/// 于是「第一条结果静默消失」。旧测试把这个缺陷写成了预期行为，已纠正。
fn parse_paths(stdout: &str) -> Vec<PathBuf> {
    stdout
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| !looks_like_error(line))
        .filter(|line| Path::new(line).is_absolute())
        .map(PathBuf::from)
        .collect()
}

fn looks_like_error(line: &str) -> bool {
    let rest = match line.strip_prefix("Error ") {
        Some(rest) => rest,
        None => return false,
    };
    // `Error 8: ...` / `Error 8`，只认「数字开头」的形式，避免误杀真实文件名
    rest.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// 当前系统 ANSI 代码页（ACP）。`es.exe` 的 stdout 按它编码，
/// 而它随系统区域设置变化：简体中文是 936，日文 932，西欧 1252。
#[cfg(windows)]
fn system_acp() -> u32 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetACP() -> u32;
    }
    // GetACP 只读系统设置，无副作用、不会失败
    unsafe { GetACP() }
}

#[cfg(not(windows))]
fn system_acp() -> u32 {
    65001
}

/// ACP → encoding_rs 的编码。只映射常见值，未知值返回 None 交给候选链兜底。
fn encoding_for_acp(acp: u32) -> Option<&'static encoding_rs::Encoding> {
    Some(match acp {
        65001 => encoding_rs::UTF_8,
        936 => encoding_rs::GBK,
        950 => encoding_rs::BIG5,
        932 => encoding_rs::SHIFT_JIS,
        949 => encoding_rs::EUC_KR,
        1252 => encoding_rs::WINDOWS_1252,
        1251 => encoding_rs::WINDOWS_1251,
        1250 => encoding_rs::WINDOWS_1250,
        _ => return None,
    })
}

/// 按候选顺序解码，选「替换字符最少」的结果。
///
/// 旧实现只有 UTF-8 → GBK 两级：在日文/西欧系统上，GBK 会把正常文字解成乱码，
/// 而且没有任何信号能说明「这次解错了」。现在的顺序是 ACP → GBK → windows-1252，
/// 编码解不干净（出现 U+FFFD）时才继续尝试下一个，全都脏就取最干净的那个。
fn decode_with_acp(bytes: &[u8], acp: u32) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    // 严格 UTF-8 优先：Everything 的 CLI 在部分版本/管道下就是 UTF-8
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }

    let mut candidates: Vec<&'static encoding_rs::Encoding> = Vec::new();
    if let Some(encoding) = encoding_for_acp(acp) {
        candidates.push(encoding);
    }
    candidates.push(encoding_rs::GBK);
    candidates.push(encoding_rs::WINDOWS_1252);

    let mut best: Option<(usize, String)> = None;
    for encoding in candidates {
        let (text, _, _) = encoding.decode(bytes);
        let bad = text.matches('\u{FFFD}').count();
        if bad == 0 {
            return text.into_owned();
        }
        if best.as_ref().map(|(worst, _)| bad < *worst).unwrap_or(true) {
            best = Some((bad, text.into_owned()));
        }
    }
    best.map(|(_, text)| text)
        .unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())
}

/// es.exe 按系统 ANSI 代码页输出（简体中文机器是 GBK），
/// 直接按 UTF-8 读会把中文路径整段丢掉。
fn decode_console(bytes: Vec<u8>) -> String {
    decode_with_acp(&bytes, system_acp())
}

/// 金丝雀探测：查询一个几乎必然存在的文件（desktop.ini）。
/// 返回 false 表示 es.exe 虽然能启动但拿不到任何结果——
/// 通常是 IPC 不通（多个 Everything 实例冲突、服务被停用），
/// 此时不能把「后端无响应」误报成「没有找到文件」。
pub fn canary(es: &Path, deadline: Instant) -> Result<bool, SearchError> {
    search(es, &["desktop.ini".to_string()], 1, deadline).map(|paths| !paths.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child_fixture_command(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().expect("test exe path"));
        command
            .args([
                "--exact",
                "services::everything::tests::child_process_fixture",
                "--nocapture",
            ])
            .env("QDC_SEARCH_CHILD_MODE", mode);
        command
    }

    #[test]
    fn child_process_fixture() {
        let Ok(mode) = std::env::var("QDC_SEARCH_CHILD_MODE") else {
            return;
        };
        match mode.as_str() {
            "sleep" => loop {
                thread::sleep(Duration::from_secs(1));
            },
            "stdout-overflow" => {
                let output = vec![b'x'; MAX_STDOUT_BYTES + 1];
                let _ = std::io::Write::write_all(&mut std::io::stdout(), &output);
            }
            "stderr-overflow" => {
                let output = vec![b'x'; MAX_STDERR_BYTES + 1];
                let _ = std::io::Write::write_all(&mut std::io::stderr(), &output);
            }
            _ => panic!("unknown child mode"),
        }
    }

    #[test]
    fn worker_pool_rejects_work_when_two_workers_and_bounded_queue_are_full() {
        use std::sync::Condvar;

        let pool = SearchWorkerPool::with_limits(2, 2);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (started_tx, started_rx) = mpsc::channel();
        for _ in 0..2 {
            let gate = Arc::clone(&gate);
            let started_tx = started_tx.clone();
            pool.submit(Box::new(move || {
                let _ = started_tx.send(());
                let (lock, ready) = &*gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = ready.wait(released).unwrap();
                }
            }))
            .unwrap();
        }
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let (done_tx, done_rx) = mpsc::channel();
        for _ in 0..2 {
            let done_tx = done_tx.clone();
            pool.submit(Box::new(move || done_tx.send(()).unwrap()))
                .unwrap();
        }
        assert_eq!(pool.submit(Box::new(|| {})), Err(SearchError::WorkerBusy));

        let (lock, ready) = &*gate;
        *lock.lock().unwrap() = true;
        ready.notify_all();
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn queued_job_reports_not_started_until_a_worker_takes_it() {
        // 场景：唯一的 worker 正卡在离线盘/网络盘的元数据调用上（不可取消），
        // 新搜索只能排队。到期时要能说清「你还没轮到」，而不是「你跑慢了」。
        use std::sync::Condvar;

        let pool = SearchWorkerPool::with_limits(1, 2);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (busy_tx, busy_rx) = mpsc::channel();
        {
            let gate = Arc::clone(&gate);
            pool.submit(Box::new(move || {
                let _ = busy_tx.send(());
                let (lock, ready) = &*gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = ready.wait(released).unwrap();
                }
            }))
            .unwrap();
        }
        busy_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let (ran_tx, ran_rx) = mpsc::channel();
        let ticket = pool
            .submit_tracked(Box::new(move || {
                let _ = ran_tx.send(());
            }))
            .unwrap();
        thread::sleep(Duration::from_millis(100));
        assert!(!ticket.started(), "worker 全忙时回执必须还是「未开工」");
        assert!(ran_rx.try_recv().is_err(), "队列里的任务不该已经执行");

        let (lock, ready) = &*gate;
        *lock.lock().unwrap() = true;
        ready.notify_all();

        ran_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("释放后队列里的任务必须被执行");
        assert!(ticket.started(), "任务真正开工后回执必须翻转");
    }

    #[test]
    fn pool_serves_new_work_again_after_saturation_is_released() {
        // 「长期饱和之后能否恢复」：worker 不是一次性资源，
        // 卡住的 I/O 一旦返回，pool 必须还能服务新请求，不能留下永久降级。
        use std::sync::Condvar;

        let pool = SearchWorkerPool::with_limits(2, 2);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (busy_tx, busy_rx) = mpsc::channel();
        for _ in 0..2 {
            let gate = Arc::clone(&gate);
            let busy_tx = busy_tx.clone();
            pool.submit(Box::new(move || {
                let _ = busy_tx.send(());
                let (lock, ready) = &*gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = ready.wait(released).unwrap();
                }
            }))
            .unwrap();
        }
        busy_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        busy_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // 队列铺满两个待执行任务；再提交一个应立刻 busy（不追加 worker）
        let (queued_tx, queued_rx) = mpsc::channel();
        for _ in 0..2 {
            let queued_tx = queued_tx.clone();
            pool.submit(Box::new(move || {
                let _ = queued_tx.send(());
            }))
            .unwrap();
        }
        assert_eq!(pool.submit(Box::new(|| {})), Err(SearchError::WorkerBusy));

        let (lock, ready) = &*gate;
        *lock.lock().unwrap() = true;
        ready.notify_all();
        queued_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        queued_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // 恢复：饱和解除后，新任务必须能跑（而不是永远 WorkerBusy）
        let (after_tx, after_rx) = mpsc::channel();
        let ticket = pool
            .submit_tracked(Box::new(move || {
                let _ = after_tx.send(());
            }))
            .expect("饱和解除后应能再次提交");
        after_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("恢复后的任务必须被执行");
        assert!(ticket.started());
    }

    #[test]
    fn queued_timeout_message_names_the_likely_cause() {
        // 用户看到的必须是可操作的：不是"超时"两个字，而是"可能卡在离线盘/网络盘"。
        let text = SearchError::WorkerQueuedTimeout.to_string();
        assert!(text.contains("队列"), "{text}");
        assert!(
            text.contains("离线盘") || text.contains("网络盘"),
            "要给出可操作的原因：{text}"
        );
        // 与"队列满、本次未执行"区分开：两者的处置不同
        assert_ne!(text, SearchError::WorkerBusy.to_string());
    }

    #[test]
    fn direct_child_timeout_is_killed_and_reaped() {
        let mut child = child_fixture_command("sleep").spawn().unwrap();
        terminate_and_reap(&mut child).unwrap();
        assert!(child.try_wait().unwrap().is_some(), "wait 必须收回直接子进程");
    }

    #[test]
    fn search_deadline_kills_and_reaps_direct_child() {
        let error = run_command_until(
            child_fixture_command("sleep"),
            Instant::now() + Duration::from_millis(150),
        )
        .unwrap_err();
        assert_eq!(error, SearchError::ProcessTimeout);
    }

    #[test]
    fn fast_exit_stdout_overflow_is_still_rejected() {
        let error = run_command_until(
            child_fixture_command("stdout-overflow"),
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap_err();
        assert_eq!(
            error,
            SearchError::OutputLimit {
                stream: "stdout",
                limit: MAX_STDOUT_BYTES,
            }
        );
    }

    #[test]
    fn stderr_output_is_also_bounded() {
        let error = run_command_until(
            child_fixture_command("stderr-overflow"),
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap_err();
        assert_eq!(
            error,
            SearchError::OutputLimit {
                stream: "stderr",
                limit: MAX_STDERR_BYTES,
            }
        );
    }

    #[test]
    fn split_terms_splits_on_whitespace() {
        assert_eq!(split_terms("会议纪要 项目A"), vec!["会议纪要", "项目A"]);
        assert_eq!(split_terms("  会议纪要   "), vec!["会议纪要"]);
        assert!(split_terms("").is_empty());
        assert!(split_terms("   ").is_empty());
    }

    #[test]
    fn split_terms_strips_quotes_but_keeps_inner_space_split() {
        // 引号在命令行里实测无效，剥掉后按 AND 处理
        assert_eq!(split_terms("\"人工智能 数学\""), vec!["人工智能", "数学"]);
        assert_eq!(split_terms("报告 \"附件\""), vec!["报告", "附件"]);
    }

    #[test]
    fn exit_code_eight_means_client_not_running() {
        let msg = explain_exit(Some(8), "Error 8: Everything IPC window not found.");
        // 必须说清「客户端没启动」，而不是猜「多实例冲突」
        assert!(msg.contains("客户端未运行"), "{msg}");
        assert!(msg.contains("IPC"), "{msg}");
    }

    #[test]
    fn other_exit_codes_keep_detail() {
        // 7 只能说「发送失败/回复无效」，不能顺带诊断成权限问题（2026-11-04 纠正）
        let denied = explain_exit(Some(7), "denied");
        assert!(denied.contains("退出码 7"), "{denied}");
        assert!(!denied.contains("管理员"), "{denied}");
        assert!(explain_exit(Some(2), "boom").contains("boom"));
        assert!(explain_exit(Some(3), "").contains('3'));
        assert!(explain_exit(None, "").contains("拿不到退出码"));
    }

    #[test]
    fn control_option_terms_are_escaped_into_query_data() {
        // Q01 的核心回归：任何 - 或 / 开头的词都不能留在选项位
        let terms = split_terms("-exit /ad -save-settings");
        assert_eq!(build_args(&terms, 3), vec!["-n", "3", "\\-exit", "\\/ad", "\\-save-settings"]);
    }

    #[test]
    fn normal_terms_are_not_modified() {
        let terms = split_terms("会议纪要 2024 报告.docx 人工智能");
        assert_eq!(
            build_args(&terms, 20),
            vec!["-n", "20", "会议纪要", "2024", "报告.docx", "人工智能"]
        );
    }

    #[test]
    fn already_escaped_term_is_not_double_escaped() {
        assert_eq!(escape_term(r"\-zzprobe.txt"), r"\-zzprobe.txt");
        // 中间的连字符不是选项前缀，保持原样
        assert_eq!(escape_term("invoice-2020"), "invoice-2020");
        assert_eq!(escape_term("invoice"), "invoice");
    }

    #[test]
    fn argv_covers_quotes_unicode_and_lone_dash() {
        // 引号在命令行无效，会被 split_terms 剥掉；单独一个 - 必须转义，
        // 否则 es.exe 会把它当「未知开关」直接返回帮助文本而不是搜索
        let terms = split_terms("\"人工智能 数学\" -");
        assert_eq!(terms, vec!["人工智能", "数学", "-"]);
        let args = build_args(&terms, 1);
        assert_eq!(args, vec!["-n", "1", "人工智能", "数学", "\\-"]);
        // 选项只出现在我们自己固定的位置，不会被查询词顶到别处
        assert_eq!(args[0], "-n");
    }

    #[test]
    fn ranked_args_keep_fixed_options_before_escaped_terms() {
        let terms = split_terms("报告 /ad");
        let files = build_ranked_args(&terms, 20, true);
        assert_eq!(&files[..2], ["-n", "20"]);
        assert!(files.contains(&"/a-d".to_string()));
        assert!(files.contains(&"-sort-descending".to_string()));
        // 用户输入的 /ad 仍被转义成查询词，不会把文件那一路变成只查文件夹
        assert_eq!(&files[files.len() - 2..], ["报告", "\\/ad"]);
        let folders = build_ranked_args(&terms, 3, false);
        assert_eq!(folders, vec!["-n", "3", "/ad", "报告", "\\/ad"]);
    }

    #[test]
    fn merge_ranked_puts_files_first_and_caps_folders() {
        let p = |s: &str| PathBuf::from(s);
        let files: Vec<PathBuf> = (0..20).map(|i| p(&format!("f{i}"))).collect();
        let folders: Vec<PathBuf> = (0..5).map(|i| p(&format!("d{i}"))).collect();
        // 文件满了：给文件夹留 3 个位置，挤掉最旧的 3 个文件
        let merged = merge_ranked(files.clone(), folders.clone(), 20);
        assert_eq!(merged.len(), 20);
        assert_eq!(merged[16], p("f16"));
        assert_eq!(&merged[17..], [p("d0"), p("d1"), p("d2")]);
        // 文件只有 2 个：剩下的位置都可给文件夹
        let merged = merge_ranked(files[..2].to_vec(), folders.clone(), 20);
        assert_eq!(merged, [p("f0"), p("f1"), p("d0"), p("d1"), p("d2"), p("d3"), p("d4")]);
        assert_eq!(folder_slots(2, 20), 18);
        assert_eq!(folder_slots(20, 20), 3);
        assert_eq!(folder_slots(0, 2), 2);
        assert!(merge_ranked(Vec::new(), Vec::new(), 0).is_empty());
    }

    #[test]
    fn build_args_never_lets_term_inject_limit() {
        let terms = split_terms("-n 9999");
        let args = build_args(&terms, 5);
        assert_eq!(args, vec!["-n", "5", "\\-n", "9999"]);
        // 唯一的 -n 是我们自己的，条数不会被用户改写
        assert_eq!(args.iter().filter(|a| *a == "-n").count(), 1);
    }

    #[test]
    fn unknown_switch_is_reported_as_our_bug() {
        // 2026-11-04 实测：把 -zzprobe.txt 直接当 argv 时 es.exe 退出码 6
        let msg = explain_exit(Some(6), "Error 6: Unknown switch.");
        assert!(msg.contains("参数构造"), "{msg}");
    }

    #[test]
    fn parse_paths_keeps_absolute_and_skips_error_text() {
        let out = "C:\\Users\\a\\会议纪要.docx\r\n\r\nD:\\课程\\人工智能\\报告.pdf\r\nError 8: not found\r\n";
        let paths = parse_paths(out);
        assert_eq!(paths.len(), 2);
        assert!(paths[0].is_absolute());
        assert!(paths[1].to_string_lossy().contains("报告.pdf"));
    }

    #[test]
    fn parse_paths_rejects_relative_lines() {
        // 相对路径不可能是 Everything 的结果；留着会让 metadata 白跑一次
        assert!(parse_paths("notes.txt").is_empty());
        assert!(parse_paths("Error 8").is_empty());
        assert!(parse_paths("").is_empty());
    }

    #[test]
    fn parse_paths_strips_bom_and_keeps_first_line() {
        // 旧测试断言「BOM 首行会丢」是正确行为，这是把缺陷写成预期；
        // 现在必须剥 BOM 后保留两行
        let out = "\u{feff}C:\\a.txt\r\nD:\\b c\\d.txt\r\n";
        let paths = parse_paths(out);
        assert_eq!(paths.len(), 2, "BOM 不能吃掉第一条结果");
        assert_eq!(paths[0].to_string_lossy(), "C:\\a.txt");
        assert!(paths[1].to_string_lossy().contains("b c"));
    }

    #[test]
    fn decode_handles_utf8_and_gbk_by_acp() {
        let text = "C:\\会议纪要 2026.txt";
        // UTF-8：不论系统 ACP 是什么都原样返回
        assert_eq!(decode_with_acp(text.as_bytes(), 936), text);

        // GBK 字节：中文系统（936）与 ACP 未知（0，落到候选链）都要还原
        let (gbk, _, _) = encoding_rs::GBK.encode(text);
        assert_eq!(decode_with_acp(&gbk, 936), text);
        assert_eq!(decode_with_acp(&gbk, 0), text);
    }

    #[test]
    fn decode_handles_japanese_code_page() {
        // 非简体中文系统：旧实现只有 UTF-8→GBK，日语路径会变成乱码
        let text = "C:\\テスト\\ファイル.txt";
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode(text);
        assert_eq!(decode_with_acp(&sjis, 932), text);
    }

    #[test]
    fn decode_handles_traditional_chinese_and_korean_code_pages() {
        // 950 Big5 / 949 EUC-KR：ACP 正确时必须逐字还原，不能只剩「没报错」
        let traditional = "C:\\專案報告 2026.txt";
        let (big5, _, _) = encoding_rs::BIG5.encode(traditional);
        assert_eq!(decode_with_acp(&big5, 950), traditional);

        let korean = "C:\\보고서\\파일.txt";
        let (euc_kr, _, _) = encoding_rs::EUC_KR.encode(korean);
        assert_eq!(decode_with_acp(&euc_kr, 949), korean);
    }

    #[test]
    fn decode_handles_cyrillic_and_central_european_code_pages() {
        // 单字节代码页同样要看 ACP：1252 与 1251 对同一批字节给出不同字母
        let cyrillic = "C:\\Отчёт 2026.txt";
        let (cp1251, _, _) = encoding_rs::WINDOWS_1251.encode(cyrillic);
        assert_eq!(decode_with_acp(&cp1251, 1251), cyrillic);
        assert_ne!(
            decode_with_acp(&cp1251, 1252),
            cyrillic,
            "1252 解 1251 字节应当解错——这才是需要 ACP 的原因"
        );

        let czech = "C:\\Zpráva\\Příloha.txt";
        let (cp1250, _, _) = encoding_rs::WINDOWS_1250.encode(czech);
        assert_eq!(decode_with_acp(&cp1250, 1250), czech);
    }

    #[test]
    fn double_byte_pages_do_not_self_correct_when_acp_is_wrong() {
        // 已知局限，不是期望行为：Big5 字节按 GBK 解也是合法字符、不产生 U+FFFD，
        // 「替换字符最少」这条判据发现不了解错。所以 ACP 正确是前提，
        // 候选链只兜「解不干净」的情况（见 docs/检查与问题.md#issues Q08）。
        let traditional = "C:\\專案報告 2026.txt";
        let (big5, _, _) = encoding_rs::BIG5.encode(traditional);
        let decoded = decode_with_acp(&big5, 936);
        assert_ne!(decoded, traditional, "GBK 解 Big5 不可能还原原字");
        assert!(
            !decoded.contains('\u{FFFD}'),
            "乱码里没有替换字符，正是候选链判不出来的原因"
        );
    }

    #[test]
    fn decode_never_panics_on_garbage_or_empty() {
        assert_eq!(decode_with_acp(b"", 936), "");
        // 非法字节也要给出字符串，不 panic、不返回空
        let text = decode_with_acp(&[0xFF, 0xFE, 0x00, 0x41], 0);
        assert!(!text.is_empty());
    }

    #[test]
    fn acp_mapping_is_stable() {
        assert_eq!(encoding_for_acp(936).map(|e| e.name()), Some("GBK"));
        assert_eq!(encoding_for_acp(932).map(|e| e.name()), Some("Shift_JIS"));
        assert_eq!(encoding_for_acp(65001).map(|e| e.name()), Some("UTF-8"));
        assert!(encoding_for_acp(0).is_none(), "未知 ACP 交给候选链，不硬猜");
    }
}
