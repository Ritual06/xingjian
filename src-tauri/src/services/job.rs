//! Windows Job Object 兜底回收（N4.1b / N4.1 的退出路径补强）。
//!
//! `Link::drop` 只覆盖「宿主正常退出」：父进程被任务管理器强杀、崩溃或调试器终止时，
//! Drop 不会执行，sidecar 会变成孤儿。Job Object 设 `KILL_ON_JOB_CLOSE` 后，
//! 最后一个句柄关闭（含父进程死亡）由内核统一杀子进程。
//!
//! 约束与已知限制：
//! - 进程内只建一个 Job，所有 sidecar 都加入它；句柄故意不关闭，直到进程退出。
//! - 若当前进程已在「不允许 breakaway」的 Job 里（部分终端/CI/沙箱），
//!   `AssignProcessToJobObject` 会失败（常见 WinError 5）。这里**不阻断启动**，
//!   只返回错误让调用方记日志——强杀回收退化为「stdin 关闭后 Python 自行退出」。
//! - 加入 Job 不影响正常 kill/wait 路径，两者可以并存。

use std::process::Child;

#[cfg(windows)]
mod imp {
    use std::process::Child;
    use std::sync::OnceLock;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// 包装裸句柄：故意永不关闭，进程退出时内核才发现「最后一个句柄关闭」并杀子进程。
    struct JobHandle(HANDLE);
    unsafe impl Send for JobHandle {}
    unsafe impl Sync for JobHandle {}

    static JOB: OnceLock<Result<JobHandle, String>> = OnceLock::new();

    fn job() -> Result<&'static JobHandle, String> {
        JOB.get_or_init(|| unsafe {
            let handle = CreateJobObjectW(None, PCWSTR::null())
                .map_err(|e| format!("CreateJobObjectW 失败：{e}"))?;

            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .map_err(|e| format!("SetInformationJobObject 失败：{e}"))?;

            Ok(JobHandle(handle))
        })
        .as_ref()
        .map_err(|e| e.clone())
    }

    pub fn assign(child: &Child) -> Result<(), String> {
        use std::os::windows::io::AsRawHandle;
        let job = job()?;
        let process = HANDLE(child.as_raw_handle() as _);
        unsafe { AssignProcessToJobObject(job.0, process) }
            .map_err(|e| format!("AssignProcessToJobObject 失败：{e}"))
    }
}

/// 把子进程加入宿主 Job：父进程被强杀时由内核回收。
pub fn assign(child: &Child) -> Result<(), String> {
    #[cfg(windows)]
    {
        imp::assign(child)
    }
    #[cfg(not(windows))]
    {
        let _ = child;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// 真实子进程加入 Job 后，由我们自己 kill：验证调用链可用，
    /// 且「已经在别的 Job 里」时会返回可读错误而不是 panic。
    #[test]
    fn assign_reports_result_without_panic() {
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 5 127.0.0.1 > NUL"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cmd");
        let assigned = assign(&child);
        // 无论成功或受限，都不能 panic；失败时信息应可读
        if let Err(message) = &assigned {
            assert!(!message.is_empty());
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
