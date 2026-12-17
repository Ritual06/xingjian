//! 单实例保护（F3，2026-11-11 真机验收发现，D34）。
//!
//! 旧行为：再次双击 exe 会再起一整套五窗 + 托盘，两个进程各自持有一个 `SettingsStore`，
//! 「设置只有一个写者」在进程层面失效，后退出的那个会把先退出的布局覆盖掉。
//!
//! 规则：**同一配置目录只允许一个实例**。键由 `QDC_CONFIG_DIR`（未设置时为默认目录）决定，
//! 所以隔离验收实例与正式实例可以并存，但同一份 `settings.json` 永远只有一个进程在写。
//! 第二个实例在建任何窗口、读任何配置之前就退出。
//!
//! **唤起已运行实例必须由它自己完成**（D35）：第一版让第二个进程用原生 `ShowWindow` 从外部把主面板
//! 显示出来，结果 Tauri 记录的显隐状态与真实窗口不一致，之后点「最小化到托盘」「关闭到托盘」都变成
//! 空操作（真机复现 F8）。现在第二个进程只 `SetEvent`，第一个进程的等待线程收到后走托盘
//! 「显示主界面」同一个函数。

use std::ffi::OsStr;

/// FNV-1a 64：只用来把路径压成内核对象名，不涉及安全。
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 由配置目录得到实例键。Windows 路径大小写不敏感，末尾分隔符不影响身份。
pub fn instance_key(config_dir: Option<&OsStr>) -> String {
    let normalized = match config_dir {
        Some(dir) if !dir.is_empty() => dir
            .to_string_lossy()
            .trim()
            .trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase(),
        _ => "default".to_string(),
    };
    format!("Yunjian-{:016x}", fnv1a64(normalized.as_bytes()))
}

pub enum Claim {
    /// 抢到了；携带「请显示主面板」事件，交给 `spawn_activation_listener`
    First(Activation),
    AlreadyRunning,
}

/// 第一个实例持有的唤起事件句柄（进程存活期内不关闭）。
pub struct Activation {
    #[cfg(windows)]
    event: imp::Handle,
}

// SAFETY: 事件句柄是进程级内核对象，可在任意线程等待
unsafe impl Send for Activation {}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    pub type Handle = *mut c_void;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const EVENT_MODIFY_STATE: u32 = 0x0002;
    const INFINITE: u32 = 0xFFFF_FFFF;
    const WAIT_OBJECT_0: u32 = 0;
    const ASFW_ANY: u32 = 0xFFFF_FFFF;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(attrs: *const c_void, initial_owner: i32, name: *const u16) -> Handle;
        fn CreateEventW(attrs: *const c_void, manual_reset: i32, initial: i32, name: *const u16) -> Handle;
        fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
        fn SetEvent(event: Handle) -> i32;
        fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetLastError() -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(pid: u32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn event_name(key: &str) -> Vec<u16> {
        wide(&format!("Local\\{key}-activate"))
    }

    /// 互斥量句柄故意不关闭：进程结束时由系统回收，正好等于「实例存活期」。
    pub fn claim(key: &str) -> Result<super::Claim, String> {
        let name = wide(&format!("Local\\{key}"));
        // SAFETY: name 以 0 结尾且在调用期间存活
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        let last = unsafe { GetLastError() };
        if mutex.is_null() {
            return Err(format!("CreateMutexW 失败，错误码 {last}"));
        }
        if last == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(mutex) };
            return Ok(super::Claim::AlreadyRunning);
        }
        let event_name = event_name(key);
        // 自动复位：每次 SetEvent 只唤起一次
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr()) };
        if event.is_null() {
            let code = unsafe { GetLastError() };
            log::warn!("单实例：建唤起事件失败（错误码 {code}），重复启动时将无法唤起主面板");
        }
        Ok(super::Claim::First(super::Activation { event }))
    }

    /// 第二个实例：允许任何进程抢前台（让第一个实例能把主面板置前），然后发信号。
    pub fn signal(key: &str) -> bool {
        let name = event_name(key);
        let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        if event.is_null() {
            return false;
        }
        unsafe {
            AllowSetForegroundWindow(ASFW_ANY);
            let ok = SetEvent(event) != 0;
            CloseHandle(event);
            ok
        }
    }

    pub fn wait(event: Handle) -> bool {
        !event.is_null() && unsafe { WaitForSingleObject(event, INFINITE) } == WAIT_OBJECT_0
    }
}

/// 启动入口调用：抢到返回 `Some(Activation)`（继续启动）；已有实例时通知它显示主面板并返回 `None`。
/// 内核对象建不出来时不拦启动，只记日志——宁可退回旧行为，也不能让应用起不来。
pub fn ensure_single(config_dir: Option<&OsStr>) -> Option<Option<Activation>> {
    let key = instance_key(config_dir);
    #[cfg(windows)]
    {
        match imp::claim(&key) {
            Ok(Claim::First(activation)) => Some(Some(activation)),
            Ok(Claim::AlreadyRunning) => {
                let signalled = imp::signal(&key);
                log::info!("单实例：同一配置目录已有实例在运行（key={key}，已通知唤起={signalled}），本进程退出");
                None
            }
            Err(error) => {
                log::warn!("单实例：{error}；按旧行为继续启动");
                Some(None)
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = key;
        Some(None)
    }
}

/// 第一个实例：后台线程等唤起信号，收到就调用 `on_activate`（由调用方切回主线程显示主面板）。
pub fn spawn_activation_listener(activation: Activation, on_activate: impl Fn() + Send + 'static) {
    #[cfg(windows)]
    {
        let spawned = std::thread::Builder::new()
            .name("qdc-single-instance".into())
            .spawn(move || {
                let activation = activation;
                while imp::wait(activation.event) {
                    on_activate();
                }
            });
        if let Err(error) = spawned {
            log::warn!("单实例：唤起监听线程启动失败：{error}");
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (activation, on_activate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn same_dir_spelled_differently_maps_to_one_instance() {
        let a = instance_key(Some(&OsString::from(r"C:\Temp\QDC\config")));
        let b = instance_key(Some(&OsString::from(r"c:\temp\qdc\config\")));
        let c = instance_key(Some(&OsString::from("C:/Temp/QDC/config")));
        assert_eq!(a, b);
        assert_eq!(a, c);
    }

    #[test]
    fn isolated_and_default_configs_are_different_instances() {
        let default = instance_key(None);
        assert_eq!(default, instance_key(Some(&OsString::new())), "空值等同未设置");
        assert_ne!(default, instance_key(Some(&OsString::from(r"C:\Temp\qdc\config"))));
        assert_ne!(
            instance_key(Some(&OsString::from(r"C:\a"))),
            instance_key(Some(&OsString::from(r"C:\b")))
        );
    }

    #[test]
    fn key_is_a_valid_kernel_object_name() {
        let key = instance_key(Some(&OsString::from(r"C:\用户\带 空格\config")));
        assert!(key.starts_with("Yunjian-"));
        assert!(!key.contains('\\'), "内核对象名里的反斜杠会被当成命名空间");
        assert!(key.is_ascii());
    }

    #[cfg(windows)]
    #[test]
    fn second_claim_signals_the_first_instead_of_starting() {
        use std::sync::mpsc;
        use std::time::Duration;

        let key = format!("Yunjian-test-{}", std::process::id());
        let Ok(Claim::First(activation)) = imp::claim(&key) else {
            panic!("第一次应抢到");
        };
        assert!(matches!(imp::claim(&key), Ok(Claim::AlreadyRunning)));

        let (tx, rx) = mpsc::channel();
        spawn_activation_listener(activation, move || {
            let _ = tx.send(());
        });
        assert!(imp::signal(&key), "第二个实例应能打开并触发唤起事件");
        rx.recv_timeout(Duration::from_secs(2)).expect("第一个实例应收到唤起信号");
        assert!(imp::signal(&key));
        rx.recv_timeout(Duration::from_secs(2)).expect("自动复位事件可反复唤起");
    }

    #[cfg(windows)]
    #[test]
    fn signal_without_a_running_instance_reports_false() {
        let key = format!("Yunjian-absent-{}", std::process::id());
        assert!(!imp::signal(&key));
    }
}
