//! 知更鸟语音服务（GPT-SoVITS）的宿主端。
//!
//! 服务是一个常驻 Python 进程（`<root>\gsv_server.py`），只监听 127.0.0.1：
//! 星笺负责拉起、加入 Job（星笺退出它就退出），并通过极简 HTTP 发 speak/stop/status。
//! - 根目录：环境变量 `YUNJIAN_GSV_ROOT`，缺省 `D:\Yunjian-voice`；文件不全就视为未安装，回退原有播报。
//! - 低优先级启动，不与壁纸/视频抢 CPU；显存不够时服务返回 503，由调用方回退。
//! - 不新增依赖：HTTP 用 std::net 手写，只和本机回环通信。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::Child;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 9881;

pub struct GsvService {
    root: Option<PathBuf>,
    port: u16,
    child: Mutex<Option<Child>>,
    /// 最近一次播报的时刻：「语音不常驻」时按它判断闲置
    last_used: Mutex<Instant>,
}

/// 语音包是否完整：有虚拟环境里的 python 和服务脚本
pub fn is_voice_root(root: &std::path::Path) -> bool {
    root.join("venv").join("Scripts").join("python.exe").is_file() && root.join("gsv_server.py").is_file()
}

/// 导入的语音包解压位置（与 `state::imported_voice_dir` 一致：应用本地数据目录下的 voice）
pub fn imported_voice_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(crate::IDENTIFIER).join("voice"))
}

impl GsvService {
    /// 测试与无语音包的机器用：永远不可用
    pub fn disabled() -> Self {
        Self { root: None, port: DEFAULT_PORT, child: Mutex::new(None), last_used: Mutex::new(Instant::now()) }
    }

    /// 语音包位置按顺序：环境变量 `YUNJIAN_GSV_ROOT` → 设置里导入的语音包 → 开发机 `D:\Yunjian-voice`
    pub fn detect() -> Self {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(v) = std::env::var("YUNJIAN_GSV_ROOT").ok().map(|v| PathBuf::from(v.trim())) {
            if !v.as_os_str().is_empty() {
                candidates.push(v);
            }
        }
        candidates.extend(imported_voice_root());
        candidates.push(PathBuf::from(r"D:\Yunjian-voice"));
        let root = candidates.into_iter().find(|r| is_voice_root(r));
        Self { root, port: DEFAULT_PORT, child: Mutex::new(None), last_used: Mutex::new(Instant::now()) }
    }

    /// 距上次播报过了多久
    pub fn idle_for(&self) -> Duration {
        self.last_used.lock().map(|t| t.elapsed()).unwrap_or_default()
    }

    /// 服务进程是否在跑（不去拉起）
    pub fn running(&self) -> bool {
        self.child_alive()
    }

    pub fn available(&self) -> bool {
        self.root.is_some()
    }

    fn addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.port))
    }

    /// 极简 HTTP/1.1：只用于本机回环、短 JSON
    fn request(&self, method: &str, path: &str, body: Option<&str>, timeout: Duration) -> Result<(u16, String), String> {
        let mut stream = TcpStream::connect_timeout(&self.addr(), timeout).map_err(|e| format!("连不上语音服务：{e}"))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        let body = body.unwrap_or("");
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(req.as_bytes()).map_err(|e| format!("语音服务写入失败：{e}"))?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).map_err(|e| format!("语音服务读取失败：{e}"))?;
        let text = String::from_utf8_lossy(&raw).into_owned();
        let status = text
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| "语音服务返回格式异常".to_string())?;
        let payload = text.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
        Ok((status, payload))
    }

    fn healthy(&self) -> bool {
        matches!(self.request("GET", "/health", None, Duration::from_millis(400)), Ok((200, _)))
    }

    fn child_alive(&self) -> bool {
        let Ok(mut guard) = self.child.lock() else { return false };
        match guard.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                _ => {
                    *guard = None;
                    false
                }
            },
            None => false,
        }
    }

    /// 确保服务在跑：没跑就拉起，等它开始监听（模型在服务内部异步加载与预热）
    pub fn ensure_running(&self, wait: Duration) -> Result<(), String> {
        let Some(root) = &self.root else { return Err("没有安装知更鸟语音包".into()) };
        if self.healthy() {
            return Ok(());
        }
        if !self.child_alive() {
            let mut cmd = std::process::Command::new(root.join("venv").join("Scripts").join("python.exe"));
            cmd.arg(root.join("gsv_server.py"))
                .args(["--port", &self.port.to_string()])
                .current_dir(root)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::fs::File::create(root.join("gsv.log")).map(std::process::Stdio::from).unwrap_or_else(|_| std::process::Stdio::null()));
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS：不弹窗、不和前台程序抢 CPU
                cmd.creation_flags(0x0800_0000 | 0x0000_4000);
            }
            let child = cmd.spawn().map_err(|e| format!("启动语音服务失败：{e}"))?;
            if let Err(e) = crate::services::job::assign(&child) {
                log::warn!("语音服务未能加入 Job（星笺被强杀时可能残留）：{e}");
            }
            if let Ok(mut guard) = self.child.lock() {
                *guard = Some(child);
            }
            log::info!("已拉起知更鸟语音服务（端口 {}）", self.port);
        }
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if self.healthy() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err("语音服务启动超时".into())
    }

    /// 开始播报（服务端异步合成并播放）。返回 Err 时调用方应回退到别的播报方式。
    pub fn speak(&self, text: &str, volume: f32) -> Result<(), String> {
        if let Ok(mut t) = self.last_used.lock() {
            *t = Instant::now();
        }
        self.ensure_running(Duration::from_secs(20))?;
        let body = serde_json::json!({ "text": text, "volume": volume }).to_string();
        match self.request("POST", "/speak", Some(&body), Duration::from_secs(3))? {
            (200, _) => Ok(()),
            (_, payload) => {
                let reason = serde_json::from_str::<serde_json::Value>(&payload)
                    .ok()
                    .and_then(|v| v["reason"].as_str().map(str::to_string))
                    .unwrap_or_else(|| "语音服务拒绝了这次播报".into());
                Err(reason)
            }
        }
    }

    /// 打断。服务没在跑时直接返回 false，不去拉起它
    pub fn stop(&self) -> bool {
        if !self.child_alive() {
            return false;
        }
        matches!(self.request("POST", "/stop", None, Duration::from_millis(500)), Ok((200, _)))
    }

    pub fn speaking(&self) -> bool {
        if !self.child_alive() {
            return false;
        }
        match self.request("GET", "/status", None, Duration::from_millis(400)) {
            Ok((200, body)) => body.contains("\"speaking\": true") || body.contains("\"speaking\":true"),
            _ => false,
        }
    }

    /// 进游戏模式等场景：让服务释放显存（进程保留，下次说话自动重载）
    pub fn unload(&self) {
        if self.child_alive() {
            let _ = self.request("POST", "/unload", None, Duration::from_secs(3));
        }
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl Drop for GsvService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_service_never_spawns_or_speaks() {
        let s = GsvService::disabled();
        assert!(!s.available());
        assert!(s.speak("你好", 0.5).is_err());
        assert!(!s.stop());
        assert!(!s.speaking());
    }
}
