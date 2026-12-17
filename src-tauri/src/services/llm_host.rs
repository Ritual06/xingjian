//! 内置本地模型：星笺自带 llama.cpp（Vulkan 版 llama-server），不再依赖 LM Studio。
//!
//! - 推理程序：安装包资源 `llama\llama-server.exe`；开发期回退 `D:\Yunjian-llm\vulkan`；
//!   环境变量 `YUNJIAN_LLM_RUNTIME`（目录）可覆盖。
//! - 模型文件：设置里的路径；为空时自动在 LM Studio 的模型目录里找 Qwen 的 Q4_K_M（跳过 mmproj 看图模块）。
//! - 参数由星笺定死：4096 上下文、单路、全部层上 GPU、关闭思考；只监听 127.0.0.1。
//! - 低优先级、加入 Job（随星笺退出）；进游戏模式时整个进程退出释放显存，下次用到再拉起。

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::services::localhttp;

pub const PORT: u16 = 8091;
pub const ALIAS: &str = "yunjian-chat";

pub fn endpoint() -> String {
    format!("http://127.0.0.1:{PORT}/v1")
}

pub struct LlmHost {
    child: Mutex<Option<Child>>,
    /// 串行化启动：并发的两个请求不会各起一个进程
    starting: Mutex<()>,
    /// 当前进程是用哪套参数（模型路径 + KV 精度）拉起的；设置一变，下次用到时重启
    launched: Mutex<String>,
    /// 最近一次用到模型的时刻：「不常驻」时按它判断闲置
    last_used: Mutex<Instant>,
}

/// 「不常驻」时闲置多久退出
pub const IDLE_UNLOAD: Duration = Duration::from_secs(5 * 60);

/// 设置里的 KV 精度 → llama-server 参数。只认三种，其余按 f16（不加参数）处理。
/// 量化 KV 需要 Flash Attention，所以一并 `-fa on`。
pub fn kv_args(kv: &str) -> Vec<String> {
    match kv {
        "q8_0" | "q4_0" => ["-fa", "on", "-ctk", kv, "-ctv", kv].map(String::from).to_vec(),
        _ => Vec::new(),
    }
}

/// 文件名里是否带某个参数量标记（如 `4b`），且前面不是数字（避免 `14b` 算成 `4b`）
pub fn has_size(name: &str, size: &str) -> bool {
    let name = name.to_lowercase();
    name.match_indices(size).any(|(i, _)| i == 0 || !name.as_bytes()[i - 1].is_ascii_digit())
}

impl Default for LlmHost {
    fn default() -> Self {
        Self::new()
    }
}

impl LlmHost {
    pub fn new() -> Self {
        Self {
            child: Mutex::new(None),
            starting: Mutex::new(()),
            launched: Mutex::new(String::new()),
            last_used: Mutex::new(Instant::now()),
        }
    }

    /// 距上次用到模型过了多久
    pub fn idle_for(&self) -> Duration {
        self.last_used.lock().map(|t| t.elapsed()).unwrap_or_default()
    }

    /// 按设置解析要加载的模型。
    /// - `custom`（或旧设置里 `auto` 但填过路径）：用设置里的路径；
    /// - `4b` / `2b`：在搜索目录里找文件名带这个参数量的 Qwen GGUF；
    /// - `auto`：有 4B 用 4B，否则 2B，否则任意 Qwen 对话模型。
    ///
    /// 搜索目录按顺序：调用方给的（安装包自带、导入的模型包），再是 LM Studio 与开发机目录。
    pub fn resolve_model(opts: &crate::models::LocalLlmSettings, roots: &[PathBuf]) -> Result<PathBuf, String> {
        let custom = opts.model_choice == "custom" || (opts.model_choice == "auto" && !opts.model_path.trim().is_empty());
        if custom {
            return Self::find_model(&opts.model_path).ok_or_else(|| "设置里选的模型文件不存在，请重新选择".to_string());
        }
        let mut all = roots.to_vec();
        if let Ok(home) = std::env::var("USERPROFILE") {
            all.push(Path::new(&home).join(".lmstudio").join("models"));
        }
        all.push(PathBuf::from(r"D:\Yunjian-llm\models"));
        let mut found = Vec::new();
        for r in &all {
            collect_gguf(r, 0, &mut found);
        }
        let want: &[&str] = match opts.model_choice.as_str() {
            "4b" => &["4b"],
            "2b" => &["2b"],
            _ => &["4b", "2b"],
        };
        for size in want {
            let pick = select_chat_model(found.iter().filter(|p| file_name(p).is_some_and(|n| has_size(n, size))).cloned());
            if let Some(p) = pick {
                return Ok(p);
            }
        }
        match opts.model_choice.as_str() {
            "4b" => Err("没有找到 Qwen3.5 4B 模型：请在设置里导入 4B 模型包".into()),
            "2b" => Err("没有找到 Qwen3.5 2B 模型：安装包自带的模型可能被删了，请重装或导入模型包".into()),
            _ => select_chat_model(found).ok_or_else(|| "找不到本地模型文件（.gguf），请在设置里导入模型包".into()),
        }
    }

    pub fn runtime_exe(resource_dir: Option<&Path>) -> Option<PathBuf> {
        let mut dirs = Vec::new();
        if let Ok(v) = std::env::var("YUNJIAN_LLM_RUNTIME") {
            if !v.trim().is_empty() {
                dirs.push(PathBuf::from(v.trim()));
            }
        }
        if let Some(r) = resource_dir {
            dirs.push(r.join("llama"));
        }
        if let Some(repo) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
            dirs.push(repo.join("src-tauri").join("resources").join("llama"));
        }
        dirs.push(PathBuf::from(r"D:\Yunjian-llm\vulkan"));
        dirs.into_iter().map(|d| d.join("llama-server.exe")).find(|p| p.is_file())
    }

    /// 设置里的路径优先；否则在 LM Studio 模型目录里找最像「Qwen + Q4_K_M」的 GGUF
    pub fn find_model(configured: &str) -> Option<PathBuf> {
        let c = configured.trim();
        if !c.is_empty() {
            let p = PathBuf::from(c);
            return p.is_file().then_some(p);
        }
        let mut roots = Vec::new();
        if let Ok(home) = std::env::var("USERPROFILE") {
            roots.push(Path::new(&home).join(".lmstudio").join("models"));
        }
        roots.push(PathBuf::from(r"D:\Yunjian-llm\models"));
        let mut found = Vec::new();
        for r in roots {
            collect_gguf(&r, 0, &mut found);
        }
        select_chat_model(found)
    }

    fn healthy(&self) -> bool {
        matches!(localhttp::request(PORT, "GET", "/health", None, Duration::from_millis(500)), Ok((200, body)) if body.contains("ok"))
    }

    pub fn is_running(&self) -> bool {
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

    /// 确保推理服务在跑且模型已加载；首次启动会顺带热身（编译显卡着色器）。
    /// 模型或 KV 精度和正在跑的那份不一样时，先停掉再按新参数拉起。
    pub fn ensure_running(
        &self,
        resource_dir: Option<&Path>,
        opts: &crate::models::LocalLlmSettings,
        roots: &[PathBuf],
        wait: Duration,
    ) -> Result<(), String> {
        let _start = self.starting.lock().map_err(|_| "内置模型启动锁失效".to_string())?;
        if let Ok(mut t) = self.last_used.lock() {
            *t = Instant::now();
        }
        let model = Self::resolve_model(opts, roots)?;
        let signature = format!("{}|{}", model.display(), opts.kv_cache);
        let same = self.launched.lock().map(|s| *s == signature).unwrap_or(false);
        if self.is_running() && !same {
            log::info!("模型设置变了，按新参数重启内置模型");
            self.stop();
        }
        if self.is_running() && self.healthy() {
            return Ok(());
        }
        if !self.is_running() {
            let exe = Self::runtime_exe(resource_dir).ok_or("找不到内置推理程序（llama-server.exe）")?;
            let log = std::env::temp_dir().join("yunjian-llm.log");
            let mut cmd = std::process::Command::new(&exe);
            cmd.arg("-m").arg(&model)
                .args(["--host", "127.0.0.1", "--port", &PORT.to_string()])
                .args(["-c", "4096", "-np", "1", "-ngl", "99", "--alias", ALIAS, "--no-webui", "--reasoning-budget", "0"])
                .args(kv_args(&opts.kv_cache))
                .current_dir(exe.parent().unwrap_or(Path::new(".")))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::fs::File::create(&log).map(std::process::Stdio::from).unwrap_or_else(|_| std::process::Stdio::null()));
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000 | 0x0000_4000); // 无窗口 + 低优先级
            }
            let child = cmd.spawn().map_err(|e| format!("启动内置模型失败：{e}"))?;
            if let Err(e) = crate::services::job::assign(&child) {
                log::warn!("内置模型未能加入 Job：{e}");
            }
            if let Ok(mut guard) = self.child.lock() {
                *guard = Some(child);
            }
            if let Ok(mut s) = self.launched.lock() {
                *s = signature;
            }
            log::info!("已拉起内置模型：{}（KV {}）", model.display(), opts.kv_cache);
        }
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if self.healthy() {
                self.warmup();
                return Ok(());
            }
            if !self.is_running() {
                return Err("内置模型进程意外退出（日志见 %TEMP%\\yunjian-llm.log）".into());
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        Err("内置模型加载超时".into())
    }

    fn warmup(&self) {
        let body = serde_json::json!({
            "model": ALIAS, "max_tokens": 1, "stream": false,
            "messages": [{ "role": "user", "content": "嗨" }]
        })
        .to_string();
        let _ = localhttp::request(PORT, "POST", "/v1/chat/completions", Some(&body), Duration::from_secs(30));
    }

    /// 退出推理进程，显存全部归还（进游戏、切到 LM Studio 时用）
    pub fn stop(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
                log::info!("内置模型已退出");
            }
        }
    }
}

impl Drop for LlmHost {
    fn drop(&mut self) {
        self.stop();
    }
}

fn file_name(p: &Path) -> Option<&str> {
    p.file_name().and_then(|n| n.to_str())
}

fn collect_gguf(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for item in read.flatten() {
        let p = item.path();
        if p.is_dir() {
            if depth < 4 {
                collect_gguf(&p, depth + 1, out);
            }
        } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")) {
            out.push(p);
        }
    }
}

fn select_chat_model(candidates: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates
        .into_iter()
        .filter_map(|path| {
            let score = score_model(&path);
            (score != i32::MIN).then_some((score, path))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, path)| path)
}

/// 越像「对话用的 Qwen 4B Q4_K_M」分越高；看图模块/嵌入模型标记为不可用
pub fn score_model(p: &Path) -> i32 {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
    if name.starts_with("mmproj") || name.contains("embed") {
        return i32::MIN;
    }
    let mut s = 0;
    if name.contains("qwen") {
        s += 100;
    }
    if name.contains("q4_k_m") {
        s += 50;
    }
    if name.contains("4b") {
        s += 20;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_chat_model_over_projector() {
        let a = PathBuf::from(r"C:\m\mmproj-Qwen_Qwen3.5-4B-f16.gguf");
        let b = PathBuf::from(r"C:\m\Qwen_Qwen3.5-4B-Q4_K_M.gguf");
        let c = PathBuf::from(r"C:\m\text-embedding-nomic.gguf");
        assert!(score_model(&b) > score_model(&a));
        assert!(score_model(&b) > score_model(&c));
        assert_eq!(select_chat_model([a.clone(), b.clone(), c.clone()]), Some(b));
        assert_eq!(select_chat_model([a, c]), None);
    }

    #[test]
    fn kv_args_only_for_known_quant_types() {
        assert!(kv_args("f16").is_empty());
        assert!(kv_args("nonsense").is_empty());
        assert_eq!(kv_args("q8_0"), vec!["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]);
        assert_eq!(kv_args("q4_0")[3], "q4_0");
    }

    #[test]
    fn size_tag_ignores_larger_numbers() {
        assert!(has_size("Qwen_Qwen3.5-4B-Q4_K_M.gguf", "4b"));
        assert!(has_size("Qwen_Qwen3.5-2B-Q4_K_M.gguf", "2b"));
        assert!(!has_size("Qwen3-14B-Q4_K_M.gguf", "4b"));
        assert!(!has_size("Qwen3.5-32B-Q4_K_M.gguf", "2b"));
    }

    #[test]
    fn resolve_picks_requested_size_from_roots() {
        let dir = std::env::temp_dir().join(format!("qdc-llm-resolve-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        for n in ["Qwen_Qwen3.5-2B-Q4_K_M.gguf", "Qwen_Qwen3.5-4B-Q4_K_M.gguf", "mmproj-Qwen_Qwen3.5-2B-f16.gguf"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let mut opts = crate::models::LocalLlmSettings::default();
        opts.model_choice = "2b".into();
        let got = LlmHost::resolve_model(&opts, std::slice::from_ref(&dir)).unwrap();
        assert!(got.ends_with("Qwen_Qwen3.5-2B-Q4_K_M.gguf"), "{got:?}");
        opts.model_choice = "custom".into();
        opts.model_path = dir.join("nope.gguf").display().to_string();
        assert!(LlmHost::resolve_model(&opts, &[]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_configured_model_is_none() {
        assert!(LlmHost::find_model(r"Z:\nope\model.gguf").is_none());
    }
}
