//! 通用 sidecar supervisor（N4.1 / N4.1b）。
//!
//! 宿主独占子进程的启动权：Vue 只能通过 Rust 命令提请求，拿不到任意命令执行能力。
//! 协议与 `backend/common/protocol.py` 一致：stdout 每行一个 JSON 对象，日志走 stderr。
//!
//! ```text
//! 请求  {"id":"<uuid>","method":"asr.transcribe","params":{},"protocol":1}
//! 成功  {"id":"<uuid>","ok":true, "result":{...}}
//! 失败  {"id":"<uuid>","ok":false,"error":"..."}
//! 事件  {"id":"","event":"asr.partial","payload":{...}}
//! ```
//!
//! ## 时间预算的唯一口径（N4.1b）
//!
//! 调用方只给**一个绝对截止时间** `deadline`，所有阶段都在这个预算里排队：
//!
//! ```text
//! deadline = 调用时刻 + 总预算          （health 5s / transcribe 20s）
//!   ├─ 本地状态锁      ≤ deadline（拿不到就 busy）
//!   ├─ 串行闸门        ≤ min(queue_wait=2s, 剩余)
//!   ├─ 启动 + 握手     ≤ min(handshake_budget=8s, 剩余)   ← 只在需要新建连接时发生
//!   └─ 写请求 + 等响应 ≤ 剩余
//! ```
//!
//! 旧实现的问题正是「先无限等锁，再从那一刻开始算预算」：并发 health 与转写会互相
//! 把对方的时间吃掉，用户看到的是「明明设了 5 秒，却等了 30 秒」。现在任何阶段超出
//! `deadline` 都直接返回，不再续命。
//!
//! ## 输出边界（N4.1b）
//!
//! - stdout/stderr **边读边限长**：不再先 `read_line` 整行再判断，单行最多 `MAX_LINE_BYTES`
//!   字节进入内存，超出部分只计数丢弃，读到换行为止；没有换行的洪水也不会把内存吃满。
//! - 响应队列**有界**（`REPLY_QUEUE_CAPACITY`），reader 用 `try_send`，满了就丢并计数，
//!   **不阻塞 reader**；洪水期间合法响应可能被丢，代价是本次请求超时——这是有意的背压。
//! - 孤儿响应、错误 ID、畸形行只进计数器（外加限频日志），不会无界堆积。
//!
//! ## 其它约束
//!
//! - **单请求串行**：同一 sidecar 同时只处理一个请求，排队超时返回 busy。
//! - **按 id 关联**：只接纳与请求 id 相同的响应，迟到/错误 id 一律按孤儿丢弃。
//! - **超时不假装取消**：超时只结束等待，不宣称杀死了子进程里正在阻塞的调用。
//! - **崩溃有限重启**：60 秒窗口内最多 3 次，超过进入 blocked，`force` 才重置。
//! - **退出回收**：`Drop` 关 stdin → kill → wait；Windows 上另有 Job Object 兜底（见 `job.rs`）。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// 协议版本。与 `backend/common/protocol.py::PROTOCOL_VERSION` 必须一致，
/// 不一致时 handshake 直接失败，而不是「先跑起来再说」。
pub const PROTOCOL_VERSION: u32 = 1;

/// stdout 单行上限。正常响应只有几百字节；超过说明对端跑飞了，不能无限吃内存。
pub const MAX_LINE_BYTES: usize = 4 << 20;

/// 响应队列容量。单请求串行下同时最多 1 条合法响应，64 是给洪水留的缓冲；
/// 满了即丢，绝不阻塞 reader（否则 stdout 管道反压会卡死子进程）。
pub const REPLY_QUEUE_CAPACITY: usize = 64;

/// 保留多少行 stderr 供诊断（足够看清 Python traceback）
const MAX_STDERR_LINES: usize = 40;
/// 单行 stderr 截断长度，避免把整段日志塞进设置/证据
const MAX_STDERR_CHARS: usize = 400;
/// stderr 单行读取上限（按字节），超出只计数丢弃
const MAX_STDERR_LINE_BYTES: usize = 16 << 10;
/// 重启窗口与次数上限
const RESTART_WINDOW: Duration = Duration::from_secs(60);
const MAX_RESTARTS: usize = 3;
/// 默认排队等待（等上一个请求结束）
pub const DEFAULT_QUEUE_WAIT: Duration = Duration::from_secs(2);
/// 首次握手预算上限（真实耗时会被 `deadline` 再裁剪一次）
pub const DEFAULT_HANDSHAKE_BUDGET: Duration = Duration::from_secs(8);
/// 限频日志：前 N 条逐条记，之后每 M 条记一次
const LOG_FIRST: u64 = 3;
const LOG_EVERY: u64 = 100;

/// 启动一个 sidecar 所需的全部信息。由 `speech` 等模块解析，supervisor 不猜路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// 供界面/日志展示的来源说明（不包含凭据）
    pub source: String,
}

impl SidecarSpec {
    pub fn new(program: impl Into<PathBuf>, args: Vec<String>, source: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args,
            cwd: None,
            source: source.into(),
        }
    }

    pub fn with_cwd(mut self, cwd: Option<PathBuf>) -> Self {
        self.cwd = cwd;
        self
    }

    /// 人类可读的启动命令（只用于日志与健康详情）
    pub fn describe(&self) -> String {
        let mut text = self.program.display().to_string();
        if !self.args.is_empty() {
            text.push(' ');
            text.push_str(&self.args.join(" "));
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Ok(serde_json::Value),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Reply { id: String, reply: Reply },
    /// 异步事件（如 `asr.capture`）：带完整 payload，宿主可以据此提前告知用户
    Event {
        name: String,
        payload: serde_json::Value,
    },
    /// 结构合法但 id 为空、也没有 event：宿主无从归属，只能记一条协议错误
    Unattributed(String),
}

/// 运行期计数：用于健康详情与证据，证明「洪水被吸收了」而不是「恰好没炸」。
#[derive(Debug, Default)]
pub struct Metrics {
    pub lines: AtomicU64,
    pub orphans: AtomicU64,
    pub malformed: AtomicU64,
    pub unattributed: AtomicU64,
    pub overflow_stdout: AtomicU64,
    pub overflow_stderr: AtomicU64,
    pub dropped_replies: AtomicU64,
    pub spawns: AtomicU64,
    pub restarts: AtomicU64,
}

impl Metrics {
    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            lines: self.lines.load(Ordering::Relaxed),
            orphans: self.orphans.load(Ordering::Relaxed),
            malformed: self.malformed.load(Ordering::Relaxed),
            unattributed: self.unattributed.load(Ordering::Relaxed),
            overflow_stdout: self.overflow_stdout.load(Ordering::Relaxed),
            overflow_stderr: self.overflow_stderr.load(Ordering::Relaxed),
            dropped_replies: self.dropped_replies.load(Ordering::Relaxed),
            spawns: self.spawns.load(Ordering::Relaxed),
            restarts: self.restarts.load(Ordering::Relaxed),
        }
    }

    fn bump(counter: &AtomicU64, what: &str) {
        let n = counter.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= LOG_FIRST || n % LOG_EVERY == 0 {
            log::warn!("sidecar {what}：累计 {n} 次");
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricsSnapshot {
    pub lines: u64,
    pub orphans: u64,
    pub malformed: u64,
    pub unattributed: u64,
    pub overflow_stdout: u64,
    pub overflow_stderr: u64,
    pub dropped_replies: u64,
    pub spawns: u64,
    pub restarts: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarError {
    /// 没有可用的 sidecar 规格（未打包、缺 Python、缺模型目录）
    NotConfigured(String),
    Spawn(String),
    /// 本请求在预算内没有等到响应；迟到的响应会被丢弃
    Timeout { method: String, budget_ms: u64 },
    Crashed(String),
    Protocol(String),
    /// 上一个请求还没结束，或本地锁在预算内拿不到
    Busy,
    /// 重启次数超限，需要显式重置
    Blocked(String),
    Remote(String),
}

impl SidecarError {
    /// 稳定的错误码，供前端/证据区分「没装」与「装了但坏了」
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotConfigured(_) => "not_configured",
            Self::Spawn(_) => "spawn_failed",
            Self::Timeout { .. } => "timeout",
            Self::Crashed(_) => "crashed",
            Self::Protocol(_) => "protocol",
            Self::Busy => "busy",
            Self::Blocked(_) => "blocked",
            Self::Remote(_) => "remote_error",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NotConfigured(m) => m.clone(),
            Self::Spawn(m) => format!("启动 sidecar 失败：{m}"),
            Self::Timeout { method, budget_ms } => {
                format!("{method} 在 {budget_ms} ms 内没有响应（未取消子进程内的阻塞调用）")
            }
            Self::Crashed(m) => format!("sidecar 已退出：{m}"),
            Self::Protocol(m) => format!("sidecar 协议错误：{m}"),
            Self::Busy => "上一个语音请求还没结束".into(),
            Self::Blocked(m) => format!("sidecar 连续失败，已停止自动重启：{m}"),
            Self::Remote(m) => m.clone(),
        }
    }
}

/// 把一行 stdout 分类。纯函数，便于单测覆盖各种畸形输入。
pub fn classify(line: &str) -> Result<Frame, String> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() {
        return Err("空行".into());
    }
    if line.len() > MAX_LINE_BYTES {
        return Err(format!("单行超过 {MAX_LINE_BYTES} 字节"));
    }

    let value: serde_json::Value =
        serde_json::from_str(line).map_err(|e| format!("不是合法 JSON：{e}"))?;
    let object = value.as_object().ok_or("顶层必须是 JSON 对象")?;

    if let Some(name) = object.get("event").and_then(|v| v.as_str()) {
        if name.trim().is_empty() {
            return Err("event 名称为空".into());
        }
        return Ok(Frame::Event {
            name: name.to_string(),
            payload: object
                .get("payload")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        });
    }

    let id = match object.get("id").and_then(|v| v.as_str()) {
        Some(id) if !id.trim().is_empty() => id.trim().to_string(),
        Some(_) => return Err("id 为空字符串".into()),
        None => return Err("缺少 id".into()),
    };

    let reply = match object.get("ok") {
        Some(serde_json::Value::Bool(true)) => Reply::Ok(
            option_to_object(object.get("result").cloned()),
        ),
        Some(serde_json::Value::Bool(false)) => Reply::Error(
            object
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("对端没有给出错误原因")
                .to_string(),
        ),
        Some(_) => return Err("ok 必须是布尔值".into()),
        None => {
            // 没有 ok 也没有 event：可能是事件漏了名字，也可能是半截响应
            return Ok(Frame::Unattributed(format!("没有 ok 字段（id={id}）")));
        }
    };

    Ok(Frame::Reply { id, reply })
}

fn option_to_object(value: Option<serde_json::Value>) -> serde_json::Value {
    value.unwrap_or_else(|| serde_json::Value::Object(Default::default()))
}

/// 有界逐行读取的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedLine {
    /// 完整一行（不含换行符），长度 ≤ limit
    Line(Vec<u8>),
    /// 这一行超过 limit：已消费到换行/EOF，`discarded` 是被丢弃的字节数
    Overflow { discarded: usize },
    /// 输入结束（EOF）
    Eof,
}

/// **边读边限长**：内存里最多保留 `limit` 字节，超出部分只计数并丢弃，读到换行为止。
///
/// 旧实现先 `read_line` 再判断长度：对端只要不发换行，就能把宿主内存撑爆，
/// 而且判断发生在整行进内存之后，等于没有上限。
pub fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> std::io::Result<BoundedLine> {
    let mut out: Vec<u8> = Vec::new();
    let mut discarded = 0usize;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            // EOF：本次一个字节都没读到就是真的没有下一行；
            // 否则把末行（可能没有换行）当作完整一行返回
            if out.is_empty() && discarded == 0 {
                return Ok(BoundedLine::Eof);
            }
            return Ok(finish_bounded(out, discarded));
        }

        match available.iter().position(|&b| b == b'\n') {
            Some(pos) => {
                let chunk = &available[..pos];
                let room = limit.saturating_sub(out.len());
                if chunk.len() <= room {
                    out.extend_from_slice(chunk);
                } else {
                    out.extend_from_slice(&chunk[..room]);
                    discarded += chunk.len() - room;
                }
                reader.consume(pos + 1);
                return Ok(finish_bounded(out, discarded));
            }
            None => {
                let len = available.len();
                let room = limit.saturating_sub(out.len());
                if len <= room {
                    out.extend_from_slice(available);
                } else {
                    out.extend_from_slice(&available[..room]);
                    discarded += len - room;
                }
                reader.consume(len);
                // 继续丢到换行；内存不会再增长
            }
        }
    }
}

fn finish_bounded(out: Vec<u8>, discarded: usize) -> BoundedLine {
    if discarded > 0 {
        BoundedLine::Overflow { discarded }
    } else {
        BoundedLine::Line(out)
    }
}

/// 等待响应的「收件箱」抽象：真实实现是 mpsc，单测里可以直接灌帧。
pub enum Incoming {
    Frame(String, Reply),
    /// 通道里暂时没有数据
    Idle,
    /// 子进程退出 / 通道关闭
    Closed,
}

/// 在预算内等到 **指定 id** 的响应。
///
/// 关键点：迟到（已超时）的响应 id 与本次不同，这里只会丢弃并继续等，
/// 不会把别的请求的结果交给调用方——这是旧实现最典型的错位来源。
pub fn wait_for_reply<F>(
    want: &str,
    budget: Duration,
    orphan_counter: &AtomicU64,
    mut next: F,
) -> Result<Reply, SidecarError>
where
    F: FnMut(Duration) -> Incoming,
{
    let deadline = Instant::now() + budget;
    // 只记数量，不存 id：错误 id 洪水持续到 deadline 也不能让宿主内存跟着涨
    let mut orphans: u64 = 0;
    loop {
        let now = Instant::now();
        if now >= deadline {
            let method = if orphans == 0 {
                "等待响应".to_string()
            } else {
                format!("等待响应（丢弃 {orphans} 条孤儿响应）")
            };
            return Err(SidecarError::Timeout {
                method,
                budget_ms: budget.as_millis() as u64,
            });
        }

        match next(deadline.saturating_duration_since(now)) {
            Incoming::Frame(id, reply) => {
                if id == want {
                    return Ok(reply);
                }
                // 迟到的旧响应：丢弃，不影响本次；日志限频，避免洪水变成日志洪水
                orphan_counter.fetch_add(1, Ordering::Relaxed);
                orphans += 1;
                if orphans <= LOG_FIRST || orphans % LOG_EVERY == 0 {
                    log::warn!("丢弃孤儿 sidecar 响应 id={id}（等待 {want}，累计 {orphans}）");
                }
            }
            Incoming::Idle => continue,
            Incoming::Closed => {
                return Err(SidecarError::Crashed(
                    "stdout 已关闭（进程退出或崩溃）".into(),
                ))
            }
        }
    }
}

/// 重启预算：短窗口内不允许无限拉起。
#[derive(Debug, Default)]
pub struct RestartBudget {
    hits: VecDeque<Instant>,
    window: Option<Duration>,
    max: Option<usize>,
}

impl RestartBudget {
    pub fn new(window: Duration, max: usize) -> Self {
        Self {
            hits: VecDeque::new(),
            window: Some(window),
            max: Some(max),
        }
    }

    fn window(&self) -> Duration {
        self.window.unwrap_or(RESTART_WINDOW)
    }

    fn max(&self) -> usize {
        self.max.unwrap_or(MAX_RESTARTS)
    }

    /// 是否还能再重启一次（只读，不记账）
    pub fn allow(&mut self, now: Instant) -> bool {
        self.gc(now);
        self.hits.len() < self.max()
    }

    /// 记一次重启/崩溃
    pub fn record(&mut self, now: Instant) {
        self.gc(now);
        self.hits.push_back(now);
    }

    fn gc(&mut self, now: Instant) {
        let window = self.window();
        while let Some(front) = self.hits.front() {
            if now.saturating_duration_since(*front) > window {
                self.hits.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn recent(&self) -> usize {
        self.hits.len()
    }
}

/// 带截止时间的本地锁获取：std 的 `Mutex` 没有超时接口，这里用 `try_lock` 轮询。
///
/// 为什么要它：`Mutex::lock()` 的等待不计入调用方预算，会让「5 秒 health」变成
/// 「先无限等锁，再等 5 秒」。所有跨模块取锁都必须走这里。
pub fn lock_within<'a, T>(mutex: &'a Mutex<T>, deadline: Instant) -> Result<MutexGuard<'a, T>, SidecarError> {
    loop {
        match mutex.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(_)) => {
                return Err(SidecarError::Crashed("状态锁中毒".into()))
            }
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(SidecarError::Busy);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

/// 一条活跃的连接。
struct Link {
    child: Child,
    stdin: ChildStdin,
    replies: Receiver<(String, Reply)>,
    alive: Arc<AtomicBool>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    /// 与宿主共享的计数器：孤儿响应在等响应的一侧才能识别，所以 Link 也要拿到它
    metrics: Arc<Metrics>,
}

impl Drop for Link {
    fn drop(&mut self) {
        // 退出回收：先关 stdin 让对端自行结束，再 kill + wait，避免僵尸进程
        let _ = self.stdin.flush();
        match self.child.try_wait() {
            Ok(Some(_)) => {}
            _ => {
                let _ = self.child.kill();
            }
        }
        let _ = self.child.wait();
    }
}

/// sidecar 句柄：串行调用、按需拉起、崩溃有限重启。
/// 异步事件回调：`name` 是协议里的 `event` 字段，`payload` 是原始 JSON。
///
/// 约定（与 N4.1b 的边界一致）：回调在 reader 线程里执行，必须短小且不阻塞；
/// 抛错/持锁过久会让 stdout 读取停下来，进而把响应队列拖满。
pub type EventSink = Arc<dyn Fn(&str, &serde_json::Value) + Send + Sync + 'static>;

pub struct Sidecar {
    spec: SidecarSpec,
    queue_wait: Duration,
    handshake_budget: Duration,
    inner: Mutex<Inner>,
    /// 单请求串行闸门（只保证「一次一个请求」，不覆盖启动/握手）
    gate: Mutex<()>,
    metrics: Arc<Metrics>,
    /// 事件回调。放在 `Mutex<Option<..>>` 里，允许进程启动之后再设置
    /// （启动顺序：AppState 先于 AppHandle 可用，事件转发只能后置注册）。
    events: Arc<Mutex<Option<EventSink>>>,
}

struct Inner {
    link: Option<Link>,
    budget: RestartBudget,
    last_error: Option<String>,
    /// 成功的握手次数，用于健康详情
    handshakes: u64,
    blocked_reason: Option<String>,
}

impl Inner {
    fn new() -> Self {
        Self {
            link: None,
            budget: RestartBudget::new(RESTART_WINDOW, MAX_RESTARTS),
            last_error: None,
            handshakes: 0,
            blocked_reason: None,
        }
    }
}

impl Sidecar {
    pub fn new(spec: SidecarSpec) -> Self {
        Self {
            spec,
            queue_wait: DEFAULT_QUEUE_WAIT,
            handshake_budget: DEFAULT_HANDSHAKE_BUDGET,
            inner: Mutex::new(Inner::new()),
            gate: Mutex::new(()),
            metrics: Arc::new(Metrics::default()),
            events: Arc::new(Mutex::new(None)),
        }
    }

    /// 注册异步事件回调（例如把 `asr.capture` 转发成 Tauri 事件）。
    /// 已经有连接时也立即生效：reader 线程每次事件都现取回调。
    pub fn set_event_sink(&self, sink: Option<EventSink>) {
        if let Ok(mut guard) = self.events.lock() {
            *guard = sink;
        }
    }

    pub fn metrics(&self) -> MetricsSnapshot {
        self.metrics.snapshot()
    }

    /// 当前子进程 PID（诊断与证据用；没有连接时返回 None）
    pub fn child_pid(&self) -> Option<u32> {
        self.inner
            .try_lock()
            .ok()
            .and_then(|inner| inner.link.as_ref().map(|link| link.child.id()))
    }

    /// 主动重置：清重启预算并回收当前连接。
    ///
    /// 走同一道闸门，因此会**等当前请求结束**（受 deadline 约束），
    /// 不会在别人转写到一半时把进程杀掉。重复调用是幂等的。
    pub fn reset_until(&self, deadline: Instant) -> Result<(), SidecarError> {
        let _gate = self.acquire_gate(deadline)?;
        let mut inner = lock_within(&self.inner, deadline)?;
        // 先放掉旧连接（Drop 里 kill + wait），再清预算
        inner.link = None;
        inner.budget = RestartBudget::new(RESTART_WINDOW, MAX_RESTARTS);
        inner.blocked_reason = None;
        inner.last_error = None;
        Ok(())
    }

    /// 一次请求：串行、带 deadline、按 id 关联。
    pub fn call(
        &self,
        method: &str,
        params: serde_json::Value,
        budget: Duration,
    ) -> Result<serde_json::Value, SidecarError> {
        self.call_until(method, params, Instant::now() + budget)
    }

    /// 同上，但接受**绝对截止时间**：调用方要能把排队、启动、握手都算进同一笔预算。
    pub fn call_until(
        &self,
        method: &str,
        params: serde_json::Value,
        deadline: Instant,
    ) -> Result<serde_json::Value, SidecarError> {
        let _gate = self.acquire_gate(deadline)?;
        let mut inner = lock_within(&self.inner, deadline)?;
        self.ensure_link(&mut inner, deadline)?;
        exchange(&mut inner, method, params, deadline)
    }

    /// 健康握手：进程在、协议版本对得上。
    pub fn health(&self, budget: Duration) -> Result<serde_json::Value, SidecarError> {
        self.call("health", serde_json::json!({}), budget)
    }

    /// 同上，接受绝对截止时间（健康检查要把排队与启动都算进同一笔预算）。
    pub fn health_until(&self, deadline: Instant) -> Result<serde_json::Value, SidecarError> {
        self.call_until("health", serde_json::json!({}), deadline)
    }

    fn acquire_gate(&self, deadline: Instant) -> Result<MutexGuard<'_, ()>, SidecarError> {
        // 排队等待本身也受总预算约束：取 queue_wait 与剩余预算的较小值
        let wait_until = deadline.min(Instant::now() + self.queue_wait);
        loop {
            match self.gate.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(_)) => {
                    return Err(SidecarError::Crashed("请求闸门锁中毒".into()))
                }
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= wait_until {
                        return Err(SidecarError::Busy);
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    fn ensure_link(&self, inner: &mut Inner, deadline: Instant) -> Result<(), SidecarError> {
        if let Some(reason) = &inner.blocked_reason {
            return Err(SidecarError::Blocked(reason.clone()));
        }

        if Instant::now() >= deadline {
            return Err(SidecarError::Timeout {
                method: "启动 sidecar".into(),
                budget_ms: 0,
            });
        }

        // 连接还在？顺手探活：reader 线程读到 EOF 会把 alive 置 false
        if let Some(link) = &inner.link {
            if link.alive.load(Ordering::SeqCst) {
                return Ok(());
            }
        }

        // 旧连接已经不可用：先放掉（Drop 里回收子进程），再判断预算
        if inner.link.take().is_some() {
            let now = Instant::now();
            inner.budget.record(now);
            self.metrics.restarts.fetch_add(1, Ordering::Relaxed);
            if !inner.budget.allow(now) {
                let reason = format!(
                    "{} 秒内已重启 {} 次",
                    RESTART_WINDOW.as_secs(),
                    inner.budget.recent()
                );
                inner.blocked_reason = Some(reason.clone());
                inner.last_error = Some(reason.clone());
                return Err(SidecarError::Blocked(reason));
            }
        }

        let link = self.spawn(inner)?;
        inner.link = Some(link);
        // 握手只验证协议版本，不要求模型已加载（模型缺失是 capable=false，不是协议错误）
        let handshake_deadline = deadline.min(Instant::now() + self.handshake_budget);
        let handshake = match inner.link.as_mut() {
            Some(link) => handshake(link, handshake_deadline),
            None => Err(SidecarError::Crashed("连接未建立".into())),
        };
        match handshake {
            Ok(()) => {
                inner.handshakes += 1;
                inner.last_error = None;
                Ok(())
            }
            Err(error) => {
                inner.last_error = Some(error.message());
                // 握手失败同样消耗重启预算，避免「启动→握手失败」空转
                inner.budget.record(Instant::now());
                self.metrics.restarts.fetch_add(1, Ordering::Relaxed);
                inner.link = None;
                Err(error)
            }
        }
    }

    fn spawn(&self, inner: &mut Inner) -> Result<Link, SidecarError> {
        if !self.spec.program.exists() {
            return Err(SidecarError::NotConfigured(format!(
                "sidecar 不存在：{}（{}）",
                self.spec.program.display(),
                self.spec.source
            )));
        }

        let mut command = Command::new(&self.spec.program);
        command
            .args(&self.spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &self.spec.cwd {
            command.current_dir(cwd);
        }
        // 不弹控制台窗口：sidecar 由托盘程序在后台拉起
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }

        let mut child = command.spawn().map_err(|e| {
            let message = format!("{}：{e}", self.spec.describe());
            inner.last_error = Some(message.clone());
            SidecarError::Spawn(message)
        })?;

        self.metrics.spawns.fetch_add(1, Ordering::Relaxed);

        // 加入 Job Object：父进程被杀时由内核回收子进程（N4.1b）。
        // 失败不阻断启动（例如受限环境），只记日志——退出路径还有 Drop 兜底。
        #[cfg(windows)]
        if let Err(error) = crate::services::job::assign(&child) {
            log::warn!("sidecar 未能加入 Job Object：{error}");
        }

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| SidecarError::Spawn("无法获取 stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| SidecarError::Spawn("无法获取 stdout".into()))?;
        let stderr = child.stderr.take();

        let alive = Arc::new(AtomicBool::new(true));
        let stderr_tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
        // 有界队列：满了 try_send 失败，由 reader 计数丢弃，绝不阻塞
        let (tx, rx) = std::sync::mpsc::sync_channel::<(String, Reply)>(REPLY_QUEUE_CAPACITY);

        // reader 线程：读行 → 分类 → 投递；全程有界，不碰子进程句柄
        {
            let alive = alive.clone();
            let metrics = self.metrics.clone();
            let events = self.events.clone();
            std::thread::Builder::new()
                .name("sidecar-stdout".into())
                .spawn(move || {
                    let mut reader = BufReader::new(stdout);
                    loop {
                        match read_bounded_line(&mut reader, MAX_LINE_BYTES) {
                            Ok(BoundedLine::Eof) => break,
                            Ok(BoundedLine::Overflow { discarded }) => {
                                Metrics::bump(&metrics.overflow_stdout, "stdout 单行超限");
                                log::warn!("sidecar stdout 单行超限，丢弃 {discarded} 字节");
                            }
                            Ok(BoundedLine::Line(bytes)) => {
                                metrics.lines.fetch_add(1, Ordering::Relaxed);
                                let text = String::from_utf8_lossy(&bytes).to_string();
                                if text.trim().is_empty() {
                                    continue;
                                }
                                match classify(&text) {
                                    Ok(Frame::Reply { id, reply }) => {
                                        if let Err(std::sync::mpsc::TrySendError::Full(_)) =
                                            tx.try_send((id, reply))
                                        {
                                            Metrics::bump(
                                                &metrics.dropped_replies,
                                                "响应队列已满，丢弃响应",
                                            );
                                        }
                                    }
                                    Ok(Frame::Event { name, payload }) => {
                                        log::debug!("sidecar 事件：{name}");
                                        // 事件不是响应：不占请求锁，也不影响队列。
                                        // 回调必须短小（这里只做一次 Tauri emit）。
                                        if let Ok(guard) = events.lock() {
                                            if let Some(sink) = guard.as_ref() {
                                                sink(&name, &payload);
                                            }
                                        }
                                    }
                                    Ok(Frame::Unattributed(detail)) => {
                                        Metrics::bump(&metrics.unattributed, "无法归属的响应");
                                        log::warn!("sidecar 响应无法归属：{detail}");
                                    }
                                    Err(error) => {
                                        Metrics::bump(&metrics.malformed, "畸形输出");
                                        log::warn!("sidecar 输出被拒绝：{error}");
                                    }
                                }
                            }
                            Err(error) => {
                                log::warn!("读取 sidecar stdout 失败：{error}");
                                break;
                            }
                        }
                    }
                    alive.store(false, Ordering::SeqCst);
                })
                .map_err(|e| SidecarError::Spawn(format!("reader 线程创建失败：{e}")))?;
        }

        // stderr 线程：同样边读边限长，脱敏后限量保留
        if let Some(stderr) = stderr {
            let tail = stderr_tail.clone();
            let metrics = self.metrics.clone();
            std::thread::Builder::new()
                .name("sidecar-stderr".into())
                .spawn(move || {
                    let mut reader = BufReader::new(stderr);
                    loop {
                        match read_bounded_line(&mut reader, MAX_STDERR_LINE_BYTES) {
                            Ok(BoundedLine::Eof) => break,
                            Ok(BoundedLine::Overflow { discarded }) => {
                                Metrics::bump(&metrics.overflow_stderr, "stderr 单行超限");
                                if let Ok(mut tail) = tail.lock() {
                                    tail.push_back(format!("‹stderr 行超长，丢弃 {discarded} 字节›"));
                                    while tail.len() > MAX_STDERR_LINES {
                                        tail.pop_front();
                                    }
                                }
                            }
                            Ok(BoundedLine::Line(bytes)) => {
                                let text = String::from_utf8_lossy(&bytes);
                                if let Ok(mut tail) = tail.lock() {
                                    tail.push_back(sanitize_stderr(&text));
                                    while tail.len() > MAX_STDERR_LINES {
                                        tail.pop_front();
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                })
                .ok();
        }

        Ok(Link {
            child,
            stdin,
            replies: rx,
            alive,
            stderr_tail,
            metrics: self.metrics.clone(),
        })
    }

    /// stderr 最后若干行，用于界面「查看原因」和证据文件。
    /// 用 `try_lock`：诊断信息不值得让健康探测卡住。
    pub fn stderr_tail(&self) -> Vec<String> {
        self.inner
            .try_lock()
            .ok()
            .and_then(|inner| {
                inner.link.as_ref().and_then(|link| {
                    link.stderr_tail
                        .try_lock()
                        .ok()
                        .map(|t| t.iter().cloned().collect())
                })
            })
            .unwrap_or_default()
    }
}

/// 握手：只验证协议版本，不要求模型已加载（模型缺失是 `capable=false`，不是协议错误）。
///
/// 接收 `&mut Link` 而不是 `&self`：调用方已持有状态锁，这里绝不能再取锁。
fn handshake(link: &mut Link, deadline: Instant) -> Result<(), SidecarError> {
    let value = match exchange_link(link, "health", serde_json::json!({}), deadline)? {
        Reply::Ok(value) => value,
        Reply::Error(message) => return Err(SidecarError::Remote(message)),
    };
    match value.get("protocolVersion").and_then(|v| v.as_u64()) {
        Some(version) if version == PROTOCOL_VERSION as u64 => Ok(()),
        Some(version) => Err(SidecarError::Protocol(format!(
            "协议版本不匹配：sidecar={version}，宿主={PROTOCOL_VERSION}"
        ))),
        None => Err(SidecarError::Protocol(
            "health 未返回 protocolVersion".into(),
        )),
    }
}

/// 在已建立连接上做一次请求/响应。只操作连接本身，不碰 supervisor 状态。
fn exchange_link(
    link: &mut Link,
    method: &str,
    params: serde_json::Value,
    deadline: Instant,
) -> Result<Reply, SidecarError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(SidecarError::Timeout {
            method: method.to_string(),
            budget_ms: 0,
        });
    }

    let id = uuid::Uuid::new_v4().to_string();
    let request = serde_json::json!({
        "id": id,
        "method": method,
        "params": params,
        "protocol": PROTOCOL_VERSION,
    });

    let line = format!("{request}\n");
    link.stdin
        .write_all(line.as_bytes())
        .and_then(|_| link.stdin.flush())
        .map_err(|error| SidecarError::Crashed(format!("写入请求失败：{error}")))?;

    let replies = &link.replies;
    let orphans = &link.metrics.orphans;
    wait_for_reply(&id, remaining, orphans, |timeout| {
        match replies.recv_timeout(timeout.min(remaining)) {
            Ok((id, reply)) => Incoming::Frame(id, reply),
            Err(RecvTimeoutError::Timeout) => Incoming::Idle,
            Err(RecvTimeoutError::Disconnected) => Incoming::Closed,
        }
    })
}

/// 带状态更新的请求：区分「对端返回错误」「超时」「进程已死」。
fn exchange(
    inner: &mut Inner,
    method: &str,
    params: serde_json::Value,
    deadline: Instant,
) -> Result<serde_json::Value, SidecarError> {
    // 先取出连接做交换；借用结束后再根据结果改状态（借用检查器要求分两步）
    let outcome = match inner.link.as_mut() {
        Some(link) => exchange_link(link, method, params, deadline),
        None => Err(SidecarError::Crashed("连接未建立".into())),
    };

    let alive = inner
        .link
        .as_ref()
        .map(|link| link.alive.load(Ordering::SeqCst))
        .unwrap_or(false);

    match outcome {
        Ok(Reply::Ok(value)) => Ok(value),
        Ok(Reply::Error(message)) => {
            inner.last_error = Some(message.clone());
            Err(SidecarError::Remote(message))
        }
        Err(error) => {
            match &error {
                // 超时只标记，不 kill：子进程里的阻塞 I/O 无法被安全打断，
                // 谎称「已取消」比明确标超时更糟。
                SidecarError::Timeout { .. } => inner.last_error = Some(error.message()),
                SidecarError::Crashed(_) => {
                    inner.last_error = Some(error.message());
                    if !alive {
                        inner.link = None;
                    }
                }
                _ => {}
            }
            Err(error)
        }
    }
}

/// stderr 脱敏：去掉控制字符（\r 会把日志刷成一行）、截断超长行。
fn sanitize_stderr(line: &str) -> String {
    let cleaned: String = line
        .chars()
        .filter(|c| !c.is_control() || *c == '\t')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > MAX_STDERR_CHARS {
        let head: String = trimmed.chars().take(MAX_STDERR_CHARS).collect();
        format!("{head}…")
    } else {
        trimmed.to_string()
    }
}

/// 定位 `resource_dir` 下是否存在指定侧车可执行文件（安装后形态）。
pub fn packaged_program(resource_dir: Option<&Path>, name: &str) -> Option<PathBuf> {
    let dir = resource_dir?;
    let candidate = dir.join(name);
    candidate.is_file().then_some(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::mpsc::{channel, Receiver};

    fn frame_line(id: &str, ok: bool, body: &str) -> String {
        if ok {
            format!(r#"{{"id":"{id}","ok":true,"result":{body}}}"#)
        } else {
            format!(r#"{{"id":"{id}","ok":false,"error":{body}}}"#)
        }
    }

    #[test]
    fn classify_routes_reply_by_id() {
        match classify(&frame_line("abc", true, r#"{"text":"你好"}"#)).unwrap() {
            Frame::Reply { id, reply } => {
                assert_eq!(id, "abc");
                assert_eq!(reply, Reply::Ok(serde_json::json!({"text": "你好"})));
            }
            other => panic!("应识别为响应：{other:?}"),
        }
    }

    #[test]
    fn classify_rejects_malformed_and_unattributed() {
        assert!(classify("[1,2,3]").is_err());
        assert!(classify("null").is_err());
        assert!(classify("not json").is_err());
        assert!(classify("").is_err());
        assert!(matches!(
            classify(r#"{"id":"x","result":{}}"#),
            Ok(Frame::Unattributed(_))
        ));
        assert!(classify(r#"{"id":"x","ok":"yes"}"#).is_err());
        // 事件必须带 payload：宿主靠 sessionId/type 判断"是不是我这次会话、怎么结束的"
        assert_eq!(
            classify(r#"{"id":"","event":"asr.partial","payload":{"sessionId":"s1"}}"#).unwrap(),
            Frame::Event {
                name: "asr.partial".into(),
                payload: serde_json::json!({ "sessionId": "s1" }),
            }
        );
        // 没有 payload 也不报错：给 Null，由上层决定忽略
        assert_eq!(
            classify(r#"{"id":"","event":"asr.capture"}"#).unwrap(),
            Frame::Event {
                name: "asr.capture".into(),
                payload: serde_json::Value::Null,
            }
        );
    }

    #[test]
    fn classify_maps_error_reply() {
        match classify(&frame_line("e1", false, r#""模型未加载""#)).unwrap() {
            Frame::Reply { id, reply } => {
                assert_eq!(id, "e1");
                assert_eq!(reply, Reply::Error("模型未加载".into()));
            }
            other => panic!("应识别为错误响应：{other:?}"),
        }
    }

    #[test]
    fn classify_truncates_oversized_line_before_parsing() {
        let huge = format!(r#"{{"id":"x","ok":true,"result":"{}"}}"#, "a".repeat(MAX_LINE_BYTES));
        assert!(classify(&huge).is_err());
    }

    fn drain(rx: Receiver<(String, Reply)>) -> impl FnMut(Duration) -> Incoming {
        move |_| match rx.try_recv() {
            Ok((id, reply)) => Incoming::Frame(id, reply),
            Err(std::sync::mpsc::TryRecvError::Empty) => Incoming::Idle,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Incoming::Closed,
        }
    }

    #[test]
    fn late_reply_is_dropped_not_delivered_to_next_request() {
        let (tx, rx) = channel();
        tx.send(("a".into(), Reply::Ok(serde_json::json!({"text": "A"}))))
            .unwrap();
        tx.send(("b".into(), Reply::Ok(serde_json::json!({"text": "B"}))))
            .unwrap();

        let orphans = AtomicU64::new(0);
        let reply =
            wait_for_reply("b", Duration::from_millis(500), &orphans, drain(rx)).unwrap();
        assert_eq!(reply, Reply::Ok(serde_json::json!({"text": "B"})));
    }

    #[test]
    fn wait_times_out_without_reply_and_reports_budget_failure() {
        let (_tx, rx) = channel::<(String, Reply)>();
        let started = Instant::now();
        let orphans = AtomicU64::new(0);
        let error =
            wait_for_reply("x", Duration::from_millis(120), &orphans, drain(rx)).unwrap_err();
        assert!(matches!(error, SidecarError::Timeout { .. }));
        assert!(started.elapsed() >= Duration::from_millis(120));
        assert_eq!(error.code(), "timeout");
    }

    #[test]
    fn wait_reports_crash_when_stream_closes() {
        let (tx, rx) = channel::<(String, Reply)>();
        drop(tx);
        let orphans = AtomicU64::new(0);
        let error =
            wait_for_reply("x", Duration::from_secs(1), &orphans, drain(rx)).unwrap_err();
        assert!(matches!(error, SidecarError::Crashed(_)));
        assert_eq!(error.code(), "crashed");
    }

    #[test]
    fn restart_budget_blocks_after_three_failures_in_window() {
        let mut budget = RestartBudget::new(Duration::from_secs(60), 3);
        let now = Instant::now();
        for _ in 0..3 {
            assert!(budget.allow(now), "预算内应允许重启");
            budget.record(now);
        }
        assert!(!budget.allow(now), "第 4 次必须被拒绝");
        assert!(budget.allow(now + Duration::from_secs(61)));
        assert_eq!(budget.recent(), 0, "过期记录要被清掉");
    }

    #[test]
    fn missing_program_is_not_configured_not_spawn_failure() {
        let spec = SidecarSpec::new(
            PathBuf::from(r"Z:\definitely\missing\speech-sidecar.exe"),
            vec![],
            "unit-test",
        );
        let sidecar = Sidecar::new(spec);
        let error = sidecar.health(Duration::from_millis(200)).unwrap_err();
        assert_eq!(error.code(), "not_configured");
        assert!(error.message().contains("sidecar 不存在"));
    }

    #[test]
    fn stderr_lines_are_sanitized_and_capped() {
        let long = "x".repeat(MAX_STDERR_CHARS + 50);
        let cleaned = sanitize_stderr(&format!("progress\rdone {long}"));
        assert!(!cleaned.contains('\r'));
        assert!(cleaned.ends_with('…'));
        assert_eq!(cleaned.chars().count(), MAX_STDERR_CHARS + 1);
    }

    #[test]
    fn packaged_program_returns_none_when_absent() {
        assert!(packaged_program(None, "speech-sidecar.exe").is_none());
        let missing = PathBuf::from(r"Z:\nope");
        assert!(packaged_program(Some(missing.as_path()), "speech-sidecar.exe").is_none());
    }

    // ---- N4.1b：有界读取 ----

    #[test]
    fn bounded_reader_keeps_short_line_intact() {
        let mut input = Cursor::new(b"{\"a\":1}\nsecond\n".to_vec());
        assert_eq!(
            read_bounded_line(&mut input, 1024).unwrap(),
            BoundedLine::Line(b"{\"a\":1}".to_vec())
        );
        assert_eq!(
            read_bounded_line(&mut input, 1024).unwrap(),
            BoundedLine::Line(b"second".to_vec())
        );
        assert_eq!(read_bounded_line(&mut input, 1024).unwrap(), BoundedLine::Eof);
    }

    #[test]
    fn bounded_reader_never_buffers_more_than_limit() {
        // 8 MiB 无换行：旧实现会整行进内存；现在只保留 limit 字节，其余丢弃
        let flood = vec![b'x'; 8 << 20];
        let mut input = Cursor::new(flood);
        let result = read_bounded_line(&mut input, 64 * 1024).unwrap();
        match result {
            BoundedLine::Overflow { discarded } => {
                assert!(discarded >= (8 << 20) - (64 * 1024));
            }
            other => panic!("应判定为超限：{other:?}"),
        }
    }

    #[test]
    fn bounded_reader_stops_at_newline_after_overflow() {
        // 超限后必须消费到换行，不能把下一行当成同一行
        let mut raw = vec![b'y'; 2000];
        raw.push(b'\n');
        raw.extend_from_slice(b"ok\n");
        let mut input = Cursor::new(raw);
        assert!(matches!(
            read_bounded_line(&mut input, 128).unwrap(),
            BoundedLine::Overflow { .. }
        ));
        assert_eq!(
            read_bounded_line(&mut input, 128).unwrap(),
            BoundedLine::Line(b"ok".to_vec())
        );
    }

    #[test]
    fn bounded_reader_handles_last_line_without_newline() {
        let mut input = Cursor::new(b"tail".to_vec());
        assert_eq!(
            read_bounded_line(&mut input, 16).unwrap(),
            BoundedLine::Line(b"tail".to_vec())
        );
        assert_eq!(read_bounded_line(&mut input, 16).unwrap(), BoundedLine::Eof);
    }

    #[test]
    fn lock_within_returns_busy_instead_of_blocking_forever() {
        let mutex = Mutex::new(0u8);
        let guard = mutex.try_lock().unwrap();
        let started = Instant::now();
        let error = lock_within(&mutex, Instant::now() + Duration::from_millis(60)).unwrap_err();
        assert_eq!(error.code(), "busy");
        assert!(started.elapsed() >= Duration::from_millis(60));
        drop(guard);
        assert!(lock_within(&mutex, Instant::now() + Duration::from_millis(50)).is_ok());
    }

    #[test]
    fn reset_is_bounded_by_deadline_when_link_is_busy() {
        // 没有真实进程也能验证：闸门被占住时 reset 不能无限等
        let sidecar = Sidecar::new(SidecarSpec::new(
            PathBuf::from(r"Z:\missing\speech-sidecar.exe"),
            vec![],
            "unit-test",
        ));
        let guard = sidecar.gate.try_lock().unwrap();
        let started = Instant::now();
        let error = sidecar
            .reset_until(Instant::now() + Duration::from_millis(80))
            .unwrap_err();
        assert_eq!(error.code(), "busy");
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(guard);
        sidecar
            .reset_until(Instant::now() + Duration::from_secs(1))
            .expect("闸门释放后 reset 应成功");
    }
}

/// N4.1b 的边界矩阵：用 `scripts/fixtures/fake_sidecar.py` 注入坏行为。
///
/// 默认 `#[ignore]`：基线不依赖 Python。显式运行：
/// `QDC_FAKE_PYTHON=<python> QDC_FAKE_SIDECAR=scripts/fixtures/fake_sidecar.py \
///  cargo test --offline sidecar_limits -- --ignored --nocapture --test-threads=1`
#[cfg(test)]
mod limits {
    use super::*;

    fn fake(mode: &str) -> Sidecar {
        let python = std::env::var("QDC_FAKE_PYTHON").expect("需要 QDC_FAKE_PYTHON");
        let script = std::env::var("QDC_FAKE_SIDECAR").expect("需要 QDC_FAKE_SIDECAR");
        Sidecar::new(SidecarSpec::new(
            python,
            vec![script, "--mode".into(), mode.into()],
            "fake-sidecar",
        ))
    }

    fn report(name: &str, started: Instant, ok: bool, detail: impl AsRef<str>) {
        println!(
            "CASE|{name}|{}|{}|{}",
            started.elapsed().as_millis(),
            if ok { "pass" } else { "fail" },
            detail.as_ref()
        );
    }

    fn pid_alive(pid: u32) -> bool {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    }

    #[test]
    #[ignore = "需要 QDC_FAKE_PYTHON/QDC_FAKE_SIDECAR；由 verify_sidecar_limits.py 驱动"]
    fn sidecar_limits_flood() {
        let sidecar = fake("flood");
        let started = Instant::now();
        let result =
            sidecar.call_until("asr.fake", serde_json::json!({}), Instant::now() + Duration::from_secs(3));
        let m = sidecar.metrics();
        let ok = result.is_ok() && (m.orphans + m.dropped_replies) > 0;
        report(
            "flood",
            started,
            ok,
            format!(
                "orphans={} dropped={} lines={} result={:?}",
                m.orphans,
                m.dropped_replies,
                m.lines,
                result.map(|v| v.get("text").cloned())
            ),
        );
        assert!(ok, "洪水后既要能应答，也要有计数证据");
    }

    #[test]
    #[ignore = "需要 QDC_FAKE_PYTHON/QDC_FAKE_SIDECAR；由 verify_sidecar_limits.py 驱动"]
    fn sidecar_limits_flood_without_consumer_drops_instead_of_blocking() {
        // 请求超时后没人再消费队列，洪水仍会继续到达：此时必须走「满即丢」，
        // 既不能阻塞 reader（会反压卡死子进程），也不能让内存随洪水线性增长。
        let sidecar = fake("flood");
        let started = Instant::now();
        // 先正常握手：1ms 预算连启动都不够，会停在 ensure_link，根本收不到洪水
        assert!(sidecar
            .health_until(Instant::now() + Duration::from_secs(5))
            .is_ok());
        let _ = sidecar.call_until("asr.fake", serde_json::json!({}), Instant::now() + Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(800));
        let m = sidecar.metrics();
        let alive_after = sidecar
            .call_until("health", serde_json::json!({}), Instant::now() + Duration::from_secs(3))
            .is_ok();
        let ok = m.dropped_replies > 0 && alive_after;
        report(
            "flood_no_consumer",
            started,
            ok,
            format!(
                "dropped={} orphans={} lines={} health_after_ok={}",
                m.dropped_replies, m.orphans, m.lines, alive_after
            ),
        );
        assert!(ok, "无人消费时应丢弃而非阻塞，且之后仍能正常服务");
    }

    #[test]
    #[ignore = "需要 QDC_FAKE_PYTHON/QDC_FAKE_SIDECAR；由 verify_sidecar_limits.py 驱动"]
    fn sidecar_limits_giant_stdout_without_newline() {
        let sidecar = fake("giant_stdout");
        let started = Instant::now();
        let result =
            sidecar.call_until("asr.fake", serde_json::json!({}), Instant::now() + Duration::from_secs(6));
        let m = sidecar.metrics();
        let elapsed = started.elapsed();
        let ok = result.is_ok() && m.overflow_stdout >= 1 && elapsed < Duration::from_secs(6);
        report(
            "giant_stdout",
            started,
            ok,
            format!("overflow={} elapsed_ms={}", m.overflow_stdout, elapsed.as_millis()),
        );
        assert!(ok, "32 MiB 无换行后仍要能继续服务");
    }

    #[test]
    #[ignore = "需要 QDC_FAKE_PYTHON/QDC_FAKE_SIDECAR；由 verify_sidecar_limits.py 驱动"]
    fn sidecar_limits_giant_stderr_without_newline() {
        let sidecar = fake("giant_stderr");
        let started = Instant::now();
        let result =
            sidecar.call_until("asr.fake", serde_json::json!({}), Instant::now() + Duration::from_secs(6));
        std::thread::sleep(Duration::from_millis(300));
        let m = sidecar.metrics();
        let tail = sidecar.stderr_tail();
        let ok = result.is_ok()
            && m.overflow_stderr >= 1
            && tail.iter().any(|line| line.contains("超长"));
        report(
            "giant_stderr",
            started,
            ok,
            format!("overflow={} tail_lines={}", m.overflow_stderr, tail.len()),
        );
        assert!(ok, "stderr 洪水不能撑大内存，也不能污染 stdout");
    }

    #[test]
    #[ignore = "需要 QDC_FAKE_PYTHON/QDC_FAKE_SIDECAR；由 verify_sidecar_limits.py 驱动"]
    fn sidecar_limits_wrong_id_times_out_and_counts_orphans() {
        let sidecar = fake("wrong_id");
        // 冷启动不进入这条用例的预算：否则测的是「Python 启动慢」而不是「错误 id」
        assert!(sidecar
            .health_until(Instant::now() + Duration::from_secs(5))
            .is_ok());
        let budget = Duration::from_millis(600);
        let started = Instant::now();
        let error = sidecar
            .call_until("asr.fake", serde_json::json!({}), Instant::now() + budget)
            .unwrap_err();
        let elapsed = started.elapsed();
        let m = sidecar.metrics();
        let ok = matches!(error, SidecarError::Timeout { .. })
            && elapsed >= Duration::from_millis(580)
            && m.orphans >= 1;
        report(
            "wrong_id",
            started,
            ok,
            format!("code={} orphans={} elapsed_ms={}", error.code(), m.orphans, elapsed.as_millis()),
        );
        assert!(ok, "错误 id 只能导致本次超时，不能被当作结果");
    }

    #[test]
    #[ignore = "需要 QDC_FAKE_PYTHON/QDC_FAKE_SIDECAR；由 verify_sidecar_limits.py 驱动"]
    fn sidecar_limits_timeout_then_recover_without_restart() {
        let sidecar = fake("stall_twice");
        let started = Instant::now();
        // 先冷启动一次：握手要给 Python 解释器留时间，超时预算只用于「请求等待」，
        // 两者混在一起会把「启动慢」误判成「请求超时后重启」。
        assert!(
            sidecar
                .health_until(Instant::now() + Duration::from_secs(5))
                .is_ok(),
            "冷启动握手失败"
        );
        let pid_before = sidecar.child_pid();
        let budget = Duration::from_millis(300);
        let first = sidecar.call_until("asr.fake", serde_json::json!({}), Instant::now() + budget);
        let second = sidecar.call_until("asr.fake", serde_json::json!({}), Instant::now() + budget);
        let pid_after_timeouts = sidecar.child_pid();
        let third = sidecar.call_until(
            "asr.fake",
            serde_json::json!({}),
            Instant::now() + Duration::from_secs(2),
        );
        let m = sidecar.metrics();
        let ok = matches!(first, Err(SidecarError::Timeout { .. }))
            && matches!(second, Err(SidecarError::Timeout { .. }))
            && third.is_ok()
            && m.spawns == 1
            && m.restarts == 0
            && pid_before == pid_after_timeouts
            && pid_after_timeouts == sidecar.child_pid();
        report(
            "timeout_recover",
            started,
            ok,
            format!(
                "spawns={} restarts={} third_ok={}",
                m.spawns,
                m.restarts,
                third.is_ok()
            ),
        );
        assert!(ok, "连续超时后应恢复，且不应重启进程");
    }

    #[test]
    #[ignore = "需要 QDC_FAKE_PYTHON/QDC_FAKE_SIDECAR；由 verify_sidecar_limits.py 驱动"]
    fn sidecar_limits_health_while_transcribing_is_bounded() {
        let sidecar = Arc::new(fake("slow"));
        let worker = {
            let sidecar = sidecar.clone();
            std::thread::spawn(move || {
                sidecar.call_until(
                    "asr.fake",
                    serde_json::json!({}),
                    Instant::now() + Duration::from_secs(3),
                )
            })
        };
        std::thread::sleep(Duration::from_millis(80));
        let started = Instant::now();
        let health = sidecar.call_until(
            "health",
            serde_json::json!({}),
            Instant::now() + Duration::from_millis(150),
        );
        let elapsed = started.elapsed();
        let worker_result = worker.join().unwrap();
        let ok = matches!(health, Err(SidecarError::Busy))
            && elapsed < Duration::from_millis(500)
            && worker_result.is_ok();
        report(
            "concurrent_health",
            started,
            ok,
            format!(
                "health={:?} elapsed_ms={} worker_ok={}",
                health.as_ref().err().map(|e| e.code()),
                elapsed.as_millis(),
                worker_result.is_ok()
            ),
        );
        assert!(ok, "并发 health 必须在自己的预算内返回 busy，而不是等转写结束");
    }

    #[test]
    #[ignore = "需要 QDC_FAKE_PYTHON/QDC_FAKE_SIDECAR；由 verify_sidecar_limits.py 驱动"]
    fn sidecar_limits_repeated_force_reset_is_idempotent() {
        let sidecar = fake("normal");
        let started = Instant::now();
        let first = sidecar.health_until(Instant::now() + Duration::from_secs(3));
        let mut resets_ok = 0;
        for _ in 0..5 {
            if sidecar
                .reset_until(Instant::now() + Duration::from_secs(2))
                .is_ok()
            {
                resets_ok += 1;
            }
        }
        let after = sidecar.health_until(Instant::now() + Duration::from_secs(3));
        let m = sidecar.metrics();
        let ok = first.is_ok() && resets_ok == 5 && after.is_ok() && m.spawns <= 2;
        report(
            "repeat_force",
            started,
            ok,
            format!(
                "resets={} spawns={} after_ok={} pid={:?}",
                resets_ok,
                m.spawns,
                after.is_ok(),
                sidecar.child_pid()
            ),
        );
        assert!(ok, "重复 force 必须幂等且不泄漏进程");
    }

    #[test]
    #[ignore = "需要 QDC_FAKE_PYTHON/QDC_FAKE_SIDECAR；由 verify_sidecar_limits.py 驱动"]
    fn sidecar_limits_drop_reclaims_child() {
        let started = Instant::now();
        let sidecar = fake("normal");
        assert!(sidecar
            .health_until(Instant::now() + Duration::from_secs(3))
            .is_ok());
        let pid = sidecar.child_pid().expect("握手后应有子进程");
        assert!(pid_alive(pid), "子进程应先存在");
        drop(sidecar);

        let mut gone = false;
        for _ in 0..40 {
            if !pid_alive(pid) {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        report("drop_reclaim", started, gone, format!("pid={pid} gone={gone}"));
        assert!(gone, "Drop 后子进程必须被回收");
    }
}
