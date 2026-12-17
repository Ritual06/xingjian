//! 网络路径（UNC / 映射网络盘）的元数据闸门（Q08，D31–D33，2026-11-11）。
//!
//! 本机实测（`docs/evidence/2026-11-11/Q08-UNC-PROBE-*`）：对不可达主机做一次 `stat`
//! 要等 **52–78 秒**才由系统报错，且第二次调用**不会**被系统缓存加速；主机名解析失败约 1.3 s；
//! 主机在线但共享不存在只要几毫秒。Windows 文件 I/O 无法从外部取消，所以这里不追求「取消」，
//! 只保证三件事：
//!
//! 1. **卡住的只是一个专用线程**：网络 stat 放到独立线程里做，调用方最多等 `NETWORK_STAT_BUDGET`；
//!    全局同一时刻只允许一个网络 stat 在途（D32），所以搜索 worker 与主线程都不会陪着等，
//!    滞留线程最多一个。
//! 2. **失联主机短期熔断**：超时或网络类错误把主机记为失联 `NETWORK_DOWN_TTL`，期间同主机路径直接
//!    报 `network_unreachable`，不再重复付 50+ 秒（D33）。
//! 3. **本地优先**：搜索时先核验本地候选，网络候选排在最后（D31），一个失联网络结果不再拖垮整页本地结果。

use std::collections::HashMap;
use std::fs::Metadata;
use std::path::Path;
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 单次网络 stat 最多等多久。实测健康的局域网共享在几十毫秒内返回；
/// 主机名解析失败约 1.3 s 也落在预算内，能拿到真实错误而不是笼统超时。
pub const NETWORK_STAT_BUDGET: Duration = Duration::from_secs(2);

/// 失联主机熔断时长。滞留线程最多一个，所以 TTL 可以短：到期后再试一次的代价
/// 只是一个后台线程，不会再占搜索 worker。
pub const NETWORK_DOWN_TTL: Duration = Duration::from_secs(60);

/// 视为「主机/网络不可达」的 Win32 错误码。
/// 不含 2/3（文件/路径不存在）、5（拒绝访问）、67（共享名不存在）——这些说明主机答话了。
const NETWORK_FAILURE_CODES: &[i32] = &[
    51,   // ERROR_REM_NOT_LIST
    53,   // ERROR_BAD_NETPATH
    54,   // ERROR_NETWORK_BUSY
    59,   // ERROR_UNEXP_NET_ERR
    64,   // ERROR_NETNAME_DELETED
    121,  // ERROR_SEM_TIMEOUT
    1203, // ERROR_NO_NET_OR_BAD_PATH
    1222, // ERROR_NO_NETWORK
    1231, // ERROR_NETWORK_UNREACHABLE
    1232, // ERROR_HOST_UNREACHABLE
    2250, // ERROR_NOT_CONNECTED（映射盘已断开）
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    Local,
    /// 主机键：UNC 为小写主机名，映射网络盘为 `Z:`
    Network(String),
}

impl Location {
    pub fn is_network(&self) -> bool {
        matches!(self, Location::Network(_))
    }
}

/// `\\server\share\x`、`\\?\UNC\server\share\x`、`//server/share/x` → `server`（小写）。
/// `\\?\C:\x`、`\\.\pipe\x` 与普通盘符路径不是 UNC。
pub fn unc_host(raw: &str) -> Option<String> {
    let s = raw.trim();
    let is_sep = |c: char| c == '\\' || c == '/';
    let rest = if let Some(r) = strip_prefix_ci(s, r"\\?\UNC\") {
        r
    } else if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") || s.starts_with("//?/") || s.starts_with("//./") {
        return None;
    } else {
        let mut chars = s.chars();
        match (chars.next(), chars.next()) {
            (Some(a), Some(b)) if is_sep(a) && is_sep(b) => &s[2..],
            _ => return None,
        }
    };
    let host: String = rest.split(is_sep).next().unwrap_or("").to_lowercase();
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// `C:\x`、`\\?\C:\x` → `C`；其它 → None
pub fn drive_letter(raw: &str) -> Option<char> {
    let s = raw.trim();
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic() => Some(letter.to_ascii_uppercase()),
        _ => None,
    }
}

/// 纯分类：盘符是否为网络盘由调用方注入（测试不碰真实系统）。
pub fn classify(raw: &str, is_remote_drive: impl Fn(char) -> bool) -> Location {
    if let Some(host) = unc_host(raw) {
        return Location::Network(host);
    }
    match drive_letter(raw) {
        Some(letter) if is_remote_drive(letter) => Location::Network(format!("{letter}:")),
        _ => Location::Local,
    }
}

pub fn locate(path: &Path) -> Location {
    classify(&path.to_string_lossy(), drive_is_remote)
}

#[cfg(windows)]
fn drive_is_remote(letter: char) -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    const DRIVE_REMOTE: u32 = 4;
    let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: root 是以 0 结尾的 UTF-16 缓冲区，调用期间存活
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

#[cfg(not(windows))]
fn drive_is_remote(_letter: char) -> bool {
    false
}

/// 处理顺序：本地在前、网络在后，各自保持原相对顺序。返回下标。
pub fn local_first_order(locations: &[Location]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..locations.len()).filter(|&i| !locations[i].is_network()).collect();
    order.extend((0..locations.len()).filter(|&i| locations[i].is_network()));
    order
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    Reachable,
    Unreachable,
}

/// 一次 stat 的结论：跑满预算即视为失联（哪怕最终成功），网络类错误码视为失联，其余说明主机在答话。
pub fn outcome_for(ok: bool, os_error: Option<i32>, elapsed: Duration) -> ProbeOutcome {
    if elapsed >= NETWORK_STAT_BUDGET {
        return ProbeOutcome::Unreachable;
    }
    if ok {
        return ProbeOutcome::Reachable;
    }
    match os_error {
        Some(code) if NETWORK_FAILURE_CODES.contains(&code) => ProbeOutcome::Unreachable,
        _ => ProbeOutcome::Reachable,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skip {
    /// 主机在熔断期内
    Down { host: String, remaining: Duration },
    /// 另一个网络 stat 还没返回
    Busy { in_flight: String },
}

#[derive(Default)]
struct GateState {
    in_flight: Option<String>,
    down_until: HashMap<String, Instant>,
}

/// 时间由调用方传入，便于单测。
#[derive(Default)]
pub struct NetworkGate {
    state: Mutex<GateState>,
}

impl NetworkGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn try_begin(&self, host: &str, now: Instant) -> Result<(), Skip> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(until) = state.down_until.get(host).copied() {
            if now < until {
                return Err(Skip::Down {
                    host: host.to_string(),
                    remaining: until - now,
                });
            }
            state.down_until.remove(host);
        }
        if let Some(other) = &state.in_flight {
            return Err(Skip::Busy {
                in_flight: other.clone(),
            });
        }
        state.in_flight = Some(host.to_string());
        Ok(())
    }

    /// 等待方超时：立刻熔断，但在途标记保留到系统调用真正返回（线程仍在占用）。
    pub fn mark_down(&self, host: &str, now: Instant) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.down_until.insert(host.to_string(), now + NETWORK_DOWN_TTL);
    }

    /// 系统调用返回：释放在途，按结论熔断或解除。
    pub fn finish(&self, host: &str, outcome: ProbeOutcome, now: Instant) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.in_flight.as_deref() == Some(host) {
            state.in_flight = None;
        }
        match outcome {
            ProbeOutcome::Reachable => {
                state.down_until.remove(host);
            }
            ProbeOutcome::Unreachable => {
                state.down_until.insert(host.to_string(), now + NETWORK_DOWN_TTL);
            }
        }
    }

    #[cfg(test)]
    fn is_down(&self, host: &str, now: Instant) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.down_until.get(host).is_some_and(|until| now < *until)
    }
}

fn global() -> &'static NetworkGate {
    static GATE: OnceLock<NetworkGate> = OnceLock::new();
    GATE.get_or_init(NetworkGate::new)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetIssue {
    pub code: &'static str,
    pub reason: String,
}

fn skip_issue(skip: Skip) -> NetIssue {
    match skip {
        Skip::Down { host, remaining } => NetIssue {
            code: "network_unreachable",
            reason: format!(
                "网络位置 {host} 最近无响应，{} 秒内跳过读取；确认网络盘已连接后重新搜索",
                remaining.as_secs().max(1)
            ),
        },
        Skip::Busy { in_flight } => NetIssue {
            code: "network_deferred",
            reason: format!("另一个网络位置（{in_flight}）的请求还没返回，本条暂未读取；稍后重新搜索"),
        },
    }
}

/// 读取错误：(Win32 错误码, 展示文本)
pub type ReadError = (Option<i32>, String);

/// 在专用线程里读网络路径元数据，最多等 `budget`（再与 `NETWORK_STAT_BUDGET` 取小）。
/// `read` 由调用方提供（含长路径重试），这里只管闸门、超时与熔断。
pub fn metadata_with<F>(host: &str, budget: Duration, read: F) -> Result<Metadata, NetIssue>
where
    F: FnOnce() -> Result<Metadata, ReadError> + Send + 'static,
{
    run_gated(global(), host, budget, read)
}

fn run_gated<T, F>(gate: &'static NetworkGate, host: &str, budget: Duration, read: F) -> Result<T, NetIssue>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ReadError> + Send + 'static,
{
    let budget = budget.min(NETWORK_STAT_BUDGET);
    if budget.is_zero() {
        return Err(NetIssue {
            code: "deadline_exceeded",
            reason: "搜索总预算已到期，未读取该网络路径".into(),
        });
    }
    gate.try_begin(host, Instant::now()).map_err(skip_issue)?;

    let (tx, rx) = mpsc::sync_channel(1);
    let thread_host = host.to_string();
    let spawned = std::thread::Builder::new()
        .name("qdc-netstat".into())
        .spawn(move || {
            let started = Instant::now();
            let result = read();
            let outcome = outcome_for(
                result.is_ok(),
                result.as_ref().err().and_then(|(code, _)| *code),
                started.elapsed(),
            );
            gate.finish(&thread_host, outcome, Instant::now());
            let _ = tx.try_send(result);
        });
    if let Err(error) = spawned {
        gate.finish(host, ProbeOutcome::Reachable, Instant::now());
        return Err(NetIssue {
            code: "metadata_unavailable",
            reason: format!("无法启动网络路径读取线程：{error}"),
        });
    }

    match rx.recv_timeout(budget) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err((_, message))) => Err(NetIssue {
            code: "metadata_unavailable",
            reason: message,
        }),
        Err(_) => {
            gate.mark_down(host, Instant::now());
            Err(NetIssue {
                code: "network_slow",
                reason: format!(
                    "网络位置 {host} 在 {} ms 内没有响应，未读取；之后 {} 秒内同一位置直接跳过",
                    budget.as_millis(),
                    NETWORK_DOWN_TTL.as_secs()
                ),
            })
        }
    }
}

/// 打开/定位前的存在性检查：本地直接问系统；网络路径走同一闸门，失联时快速失败而不是冻结调用线程。
pub fn exists_guarded(path: &Path) -> Result<bool, NetIssue> {
    match locate(path) {
        Location::Local => Ok(path.exists()),
        Location::Network(host) => {
            let owned = path.to_path_buf();
            run_gated(global(), &host, NETWORK_STAT_BUDGET, move || match std::fs::metadata(&owned) {
                Ok(_) => Ok(true),
                Err(e) if matches!(e.raw_os_error(), Some(2) | Some(3)) => Ok(false),
                Err(e) => Err((e.raw_os_error(), e.to_string())),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leak_gate() -> &'static NetworkGate {
        Box::leak(Box::new(NetworkGate::new()))
    }

    #[test]
    fn unc_host_recognises_all_unc_spellings() {
        assert_eq!(unc_host(r"\\NAS\share\a.txt").as_deref(), Some("nas"));
        assert_eq!(unc_host(r"\\?\UNC\Nas01\share\a.txt").as_deref(), Some("nas01"));
        assert_eq!(unc_host(r"\\?\unc\192.0.2.1\s\a").as_deref(), Some("192.0.2.1"));
        assert_eq!(unc_host("//nas/share/a.txt").as_deref(), Some("nas"));
        assert_eq!(unc_host(r"\\localhost\C$\Windows\win.ini").as_deref(), Some("localhost"));
    }

    #[test]
    fn local_and_device_paths_are_not_unc() {
        for raw in [r"C:\Users\a.txt", r"\\?\C:\very\long\a.txt", r"\\.\pipe\x", r"\\", r"\\\x", "relative\\a", ""] {
            assert_eq!(unc_host(raw), None, "{raw}");
        }
    }

    #[test]
    fn mapped_network_drive_is_network_and_local_drive_is_not() {
        let remote = |c: char| c == 'Z';
        assert_eq!(classify(r"Z:\docs\a.txt", remote), Location::Network("Z:".into()));
        assert_eq!(classify(r"\\?\z:\docs\a.txt", remote), Location::Network("Z:".into()));
        assert_eq!(classify(r"C:\docs\a.txt", remote), Location::Local);
        assert_eq!(classify(r"\\nas\s\a.txt", remote), Location::Network("nas".into()));
    }

    #[test]
    fn local_candidates_are_checked_before_network_ones_keeping_relative_order() {
        let locs = vec![
            Location::Network("nas".into()),
            Location::Local,
            Location::Network("Z:".into()),
            Location::Local,
        ];
        assert_eq!(local_first_order(&locs), vec![1, 3, 0, 2]);
        assert_eq!(local_first_order(&[]), Vec::<usize>::new());
    }

    #[test]
    fn outcome_separates_host_failures_from_host_answers() {
        let fast = Duration::from_millis(30);
        assert_eq!(outcome_for(true, None, fast), ProbeOutcome::Reachable);
        // 实测：64 不可达 IP、53 主机名解析失败
        assert_eq!(outcome_for(false, Some(64), fast), ProbeOutcome::Unreachable);
        assert_eq!(outcome_for(false, Some(53), fast), ProbeOutcome::Unreachable);
        // 主机答话了：共享不存在 / 文件不存在 / 拒绝访问
        for code in [67, 2, 3, 5] {
            assert_eq!(outcome_for(false, Some(code), fast), ProbeOutcome::Reachable, "{code}");
        }
        // 跑满预算即失联，哪怕最终成功
        assert_eq!(outcome_for(true, None, NETWORK_STAT_BUDGET), ProbeOutcome::Unreachable);
    }

    #[test]
    fn gate_allows_one_network_stat_in_flight_and_breaks_down_hosts() {
        let gate = NetworkGate::new();
        let t0 = Instant::now();
        assert!(gate.try_begin("nas", t0).is_ok());
        assert_eq!(
            gate.try_begin("other", t0),
            Err(Skip::Busy { in_flight: "nas".into() })
        );
        gate.finish("nas", ProbeOutcome::Unreachable, t0);
        assert!(gate.is_down("nas", t0));
        assert!(matches!(gate.try_begin("nas", t0 + Duration::from_secs(1)), Err(Skip::Down { .. })));
        // 熔断不影响别的主机
        assert!(gate.try_begin("other", t0).is_ok());
        gate.finish("other", ProbeOutcome::Reachable, t0);
        // 到期后可再试，成功则解除
        let later = t0 + NETWORK_DOWN_TTL + Duration::from_millis(1);
        assert!(!gate.is_down("nas", later));
        assert!(gate.try_begin("nas", later).is_ok());
        gate.finish("nas", ProbeOutcome::Reachable, later);
        assert!(!gate.is_down("nas", later));
    }

    #[test]
    fn timeout_marks_host_down_immediately_but_keeps_in_flight_until_io_returns() {
        let gate = leak_gate();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let started = Instant::now();
        let result: Result<(), NetIssue> = run_gated(gate, "nas", Duration::from_millis(50), move || {
            let _ = release_rx.recv();
            Err((Some(64), "网络名不再可用".into()))
        });
        let waited = started.elapsed();
        assert_eq!(result.unwrap_err().code, "network_slow");
        assert!(waited < Duration::from_secs(1), "调用方只等预算，实际 {waited:?}");
        assert!(gate.is_down("nas", Instant::now()));
        // 系统调用还没返回：别的网络路径被推迟，而不是再派一个线程去卡
        let busy: Result<(), NetIssue> = run_gated(gate, "other", Duration::from_millis(50), || Ok(()));
        assert_eq!(busy.unwrap_err().code, "network_deferred");
        // 同主机在熔断期内直接跳过
        let down: Result<(), NetIssue> = run_gated(gate, "nas", Duration::from_millis(50), || Ok(()));
        assert_eq!(down.unwrap_err().code, "network_unreachable");

        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if run_gated::<(), _>(gate, "other", Duration::from_millis(200), || Ok(())).is_ok() {
                break;
            }
            assert!(Instant::now() < deadline, "滞留线程返回后应释放在途标记");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn fast_answer_passes_through_and_host_error_is_reported_as_metadata_issue() {
        let gate = leak_gate();
        let ok: Result<u32, NetIssue> = run_gated(gate, "nas", Duration::from_millis(500), || Ok(7));
        assert_eq!(ok.unwrap(), 7);
        let missing: Result<u32, NetIssue> =
            run_gated(gate, "nas", Duration::from_millis(500), || Err((Some(2), "找不到文件".into())));
        let issue = missing.unwrap_err();
        assert_eq!(issue.code, "metadata_unavailable");
        assert!(!gate.is_down("nas", Instant::now()), "主机答话了，不应熔断");
    }

    #[test]
    fn zero_budget_never_spawns_io() {
        let gate = leak_gate();
        let r: Result<(), NetIssue> = run_gated(gate, "nas", Duration::ZERO, || panic!("不应执行"));
        assert_eq!(r.unwrap_err().code, "deadline_exceeded");
    }

    /// 真实不可达 UNC（TEST-NET-1，RFC 5737）：系统要 50 s 以上才报错，这里只证调用方 ≤ 预算返回。
    /// 默认忽略：会留下一个后台线程到系统超时，并向文档保留地址发 SMB 连接请求。
    #[test]
    #[ignore]
    fn real_unreachable_unc_returns_within_budget() {
        let path = Path::new(r"\\192.0.2.1\qdc-share\a.txt");
        assert!(locate(path).is_network());
        let started = Instant::now();
        let result = exists_guarded(path);
        let waited = started.elapsed();
        assert!(waited < NETWORK_STAT_BUDGET + Duration::from_millis(500), "{waited:?}");
        assert_eq!(result.unwrap_err().code, "network_slow");
        let again = Instant::now();
        assert_eq!(exists_guarded(path).unwrap_err().code, "network_unreachable");
        assert!(again.elapsed() < Duration::from_millis(50));
    }
}
