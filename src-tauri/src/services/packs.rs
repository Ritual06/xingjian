//! 资源包导入：模型包（.gguf 或含 .gguf 的 .zip）与语音包（.zip）。
//!
//! 分发版安装包只带 Qwen3.5 2B；4B 与知更鸟语音以「资源包」形式在设置里导入（2026-11-16 用户决定）。
//! - 模型包：校验 GGUF 文件头后复制（或解压）到应用本地数据目录的 `models`，`llm_host` 会在那里找；
//! - 语音包：用系统自带的 `tar.exe` 解压到临时目录，确认是完整语音包后再换到 `voice`，
//!   并把虚拟环境 `pyvenv.cfg` 里的 Python 路径改成新位置（打包机器上的绝对路径在新电脑上不存在）。
//! 文件选择用 Windows 自带的打开对话框，不额外引插件。

use std::path::{Path, PathBuf};

/// GGUF 文件前 4 个字节
pub fn is_gguf(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 4];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head == b"GGUF"
}

/// 用系统 tar.exe 解压 zip（Windows 10 1803 起自带，支持大于 4 GB 的 zip64）
fn extract_zip(zip: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("建不了目录 {}：{e}", dest.display()))?;
    let tar = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("tar.exe"));
    let mut cmd = std::process::Command::new(tar);
    cmd.arg("-xf").arg(zip).arg("-C").arg(dest);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| format!("解压程序启动失败：{e}"))?;
    if !out.status.success() {
        return Err(format!("解压失败：{}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

fn collect_files(dir: &Path, ext: &str, depth: u8, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for item in read.flatten() {
        let p = item.path();
        if p.is_dir() {
            if depth < 4 {
                collect_files(&p, ext, depth + 1, out);
            }
        } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
            out.push(p);
        }
    }
}

/// 导入模型包，返回导入后的 .gguf 路径（多个时返回对话模型那个）
pub fn import_model(src: &Path, models_dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(models_dir).map_err(|e| format!("建不了模型目录：{e}"))?;
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "gguf" => {
            if !is_gguf(src) {
                return Err("这个文件不是 GGUF 模型（文件头不对）".into());
            }
            let name = src.file_name().ok_or("文件名无效")?;
            let dest = models_dir.join(name);
            if dest != src {
                std::fs::copy(src, &dest).map_err(|e| format!("复制模型失败：{e}"))?;
            }
            Ok(vec![dest])
        }
        "zip" => {
            let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("model-pack");
            let dest = models_dir.join(stem);
            extract_zip(src, &dest)?;
            let mut found = Vec::new();
            collect_files(&dest, "gguf", 0, &mut found);
            found.retain(|p| is_gguf(p));
            if found.is_empty() {
                let _ = std::fs::remove_dir_all(&dest);
                return Err("压缩包里没有 GGUF 模型".into());
            }
            Ok(found)
        }
        _ => Err("模型包只认 .gguf 或 .zip".into()),
    }
}

/// 解压出来的目录里找真正的语音包根（压缩包里可能多包了一层文件夹）
fn find_voice_root(dir: &Path) -> Option<PathBuf> {
    if crate::services::gsv::is_voice_root(dir) {
        return Some(dir.to_path_buf());
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir() && crate::services::gsv::is_voice_root(p))
}

/// `pyvenv.cfg` 的 `home = …` 改到语音包自带的 Python（`python311`）；没带就不动
pub fn fix_venv_home(cfg_text: &str, new_home: &Path) -> String {
    cfg_text
        .lines()
        .map(|line| {
            if line.trim_start().to_ascii_lowercase().starts_with("home") && line.contains('=') {
                format!("home = {}", new_home.display())
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n"
}

/// 导入语音包（.zip）到 `voice_dir`。已有的语音包先挪到 `voice.old`，成功后删掉。
pub fn import_voice(src: &Path, voice_dir: &Path) -> Result<PathBuf, String> {
    if !src.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        return Err("语音包是一个 .zip 压缩包".into());
    }
    let parent = voice_dir.parent().ok_or("语音目录无效")?;
    let staging = parent.join("voice.importing");
    let _ = std::fs::remove_dir_all(&staging);
    extract_zip(src, &staging)?;
    let root = find_voice_root(&staging).ok_or_else(|| {
        let _ = std::fs::remove_dir_all(&staging);
        "压缩包里不是完整的语音包（缺 venv\\Scripts\\python.exe 或 gsv_server.py）".to_string()
    })?;
    let old = parent.join("voice.old");
    let _ = std::fs::remove_dir_all(&old);
    if voice_dir.exists() {
        std::fs::rename(voice_dir, &old).map_err(|e| format!("旧语音包挪不开（可能还在用）：{e}"))?;
    }
    std::fs::rename(&root, voice_dir).map_err(|e| format!("语音包放不到位：{e}"))?;
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&old);

    let python = voice_dir.join("python311");
    let cfg = voice_dir.join("venv").join("pyvenv.cfg");
    if python.join("python.exe").is_file() {
        if let Ok(text) = std::fs::read_to_string(&cfg) {
            std::fs::write(&cfg, fix_venv_home(&text, &python)).map_err(|e| format!("改不了 pyvenv.cfg：{e}"))?;
        }
    }
    Ok(voice_dir.to_path_buf())
}

/// Windows 打开文件对话框。`filters` 是 (说明, "*.gguf;*.zip") 列表；取消返回 None。
/// 必须在单线程套间里跑：这里自己起一个线程。
#[cfg(windows)]
pub fn pick_file(title: &str, filters: &[(&str, &str)]) -> Option<PathBuf> {
    let title = title.to_string();
    let filters: Vec<(String, String)> = filters.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    std::thread::spawn(move || unsafe {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
        use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};

        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let names: Vec<HSTRING> = filters.iter().map(|(n, _)| HSTRING::from(n.as_str())).collect();
        let specs: Vec<HSTRING> = filters.iter().map(|(_, s)| HSTRING::from(s.as_str())).collect();
        let spec: Vec<COMDLG_FILTERSPEC> = names
            .iter()
            .zip(&specs)
            .map(|(n, s)| COMDLG_FILTERSPEC { pszName: PCWSTR(n.as_ptr()), pszSpec: PCWSTR(s.as_ptr()) })
            .collect();
        let _ = dialog.SetFileTypes(&spec);
        let _ = dialog.SetTitle(&HSTRING::from(title.as_str()));
        dialog.Show(None).ok()?;
        let item = dialog.GetResult().ok()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        path.map(PathBuf::from)
    })
    .join()
    .ok()
    .flatten()
}

#[cfg(not(windows))]
pub fn pick_file(_title: &str, _filters: &[(&str, &str)]) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn venv_home_is_rewritten_and_other_lines_kept() {
        let text = "home = D:\\Yunjian-voice\\python311\ninclude-system-site-packages = false\nversion = 3.11.9\n";
        let out = fix_venv_home(text, Path::new(r"C:\Users\x\AppData\Local\com.yunjian.desktop\voice\python311"));
        assert!(out.starts_with(r"home = C:\Users\x\AppData\Local\com.yunjian.desktop\voice\python311"));
        assert!(out.contains("include-system-site-packages = false"));
        assert!(out.contains("version = 3.11.9"));
    }

    #[test]
    fn model_import_rejects_non_gguf_and_copies_real_one() {
        let dir = std::env::temp_dir().join(format!("qdc-pack-{}", std::process::id()));
        let src_dir = dir.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let fake = src_dir.join("fake.gguf");
        std::fs::write(&fake, b"NOPE").unwrap();
        assert!(import_model(&fake, &dir.join("models")).is_err());
        let real = src_dir.join("Qwen_Qwen3.5-4B-Q4_K_M.gguf");
        std::fs::write(&real, b"GGUF\x03\x00\x00\x00").unwrap();
        let got = import_model(&real, &dir.join("models")).unwrap();
        assert!(got[0].is_file() && is_gguf(&got[0]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
