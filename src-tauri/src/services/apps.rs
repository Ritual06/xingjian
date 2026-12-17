//! 按名字打开已安装的软件。
//!
//! 边界：只在「开始菜单」的快捷方式里找（用户与全体用户两处），
//! 这些是安装程序登记过的入口；不接受任意路径、不执行搜索结果里的文件。
//! 卸载、帮助、官网之类的快捷方式一律跳过。

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub name: String,
    pub path: PathBuf,
}

/// 名字里带这些词的快捷方式不是「软件本体」
const SKIP: &[&str] = &["卸载", "uninstall", "帮助", "help", "readme", "官网", "website", "修复", "repair", "更新", "update", "说明"];

/// 口语里的叫法 → 开始菜单里可能的名字
fn aliases(query: &str) -> Vec<String> {
    let q = norm(query);
    let mut out = vec![query.trim().to_string()];
    let table: &[(&[&str], &[&str])] = &[
        (&["微信", "wechat", "weixin"], &["微信", "WeChat", "Weixin"]),
        (&["qq"], &["QQ"]),
        (&["网易云", "网易云音乐"], &["网易云音乐"]),
        (&["vscode", "vs code", "代码编辑器"], &["Visual Studio Code"]),
        (&["word"], &["Word"]),
        (&["excel"], &["Excel"]),
        (&["ppt", "powerpoint"], &["PowerPoint"]),
        (&["计算器"], &["计算器", "Calculator"]),
        (&["钉钉"], &["钉钉", "DingTalk"]),
        (&["飞书"], &["飞书", "Feishu", "Lark"]),
        (&["steam"], &["Steam"]),
        (&["谷歌浏览器", "chrome"], &["Google Chrome"]),
        (&["edge"], &["Microsoft Edge"]),
        (&["火狐"], &["Firefox"]),
    ];
    for (keys, names) in table {
        if keys.iter().any(|k| norm(k) == q) {
            out.extend(names.iter().map(|s| s.to_string()));
        }
    }
    out
}

/// 「浏览器」「上网」这类泛称：先用系统默认浏览器，再按常见浏览器顺序找
pub fn is_generic_browser(query: &str) -> bool {
    matches!(norm(query).as_str(), "浏览器" | "网页" | "上网" | "browser" | "默认浏览器")
}

pub fn browser_candidates(default_prog_id: Option<&str>) -> Vec<&'static str> {
    let mut list = vec![];
    if let Some(id) = default_prog_id {
        let id = id.to_ascii_lowercase();
        let preferred = if id.contains("msedge") {
            Some("Microsoft Edge")
        } else if id.contains("chrome") {
            Some("Google Chrome")
        } else if id.contains("firefox") {
            Some("Firefox")
        } else if id.contains("brave") {
            Some("Brave")
        } else if id.contains("opera") {
            Some("Opera")
        } else if id.contains("qqbrowser") {
            Some("QQ浏览器")
        } else if id.contains("360") {
            Some("360安全浏览器")
        } else {
            None
        };
        list.extend(preferred);
    }
    for name in ["Microsoft Edge", "Google Chrome", "Firefox", "Brave", "Opera", "QQ浏览器", "360安全浏览器", "360极速浏览器"] {
        if !list.contains(&name) {
            list.push(name);
        }
    }
    list
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

/// 在条目里找最像的一个：完全一致 > 以它开头 > 包含；同档取名字最短的
pub fn best_match(query: &str, entries: &[AppEntry]) -> Option<AppEntry> {
    let wants: Vec<String> = aliases(query).iter().map(|s| norm(s)).filter(|s| !s.is_empty()).collect();
    let mut best: Option<(u8, usize, &AppEntry)> = None;
    for entry in entries {
        let name = norm(&entry.name);
        if SKIP.iter().any(|k| name.contains(&norm(k))) {
            continue;
        }
        let score = wants
            .iter()
            .map(|w| {
                if &name == w {
                    3
                } else if name.starts_with(w.as_str()) {
                    2
                } else if w.chars().count() >= 2 && name.contains(w.as_str()) {
                    1
                } else {
                    0
                }
            })
            .max()
            .unwrap_or(0);
        if score == 0 {
            continue;
        }
        let len = name.chars().count();
        let better = match best {
            None => true,
            Some((s, l, _)) => score > s || (score == s && len < l),
        };
        if better {
            best = Some((score, len, entry));
        }
    }
    best.map(|(_, _, e)| e.clone())
}

pub fn start_menu_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Ok(appdata) = std::env::var("APPDATA") {
        dirs.push(Path::new(&appdata).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(pd) = std::env::var("ProgramData") {
        dirs.push(Path::new(&pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    dirs
}

/// 扫开始菜单（最多 4 层），只收 .lnk / .appref-ms
pub fn scan(dirs: &[PathBuf]) -> Vec<AppEntry> {
    fn walk(dir: &Path, depth: u8, out: &mut Vec<AppEntry>) {
        let Ok(read) = std::fs::read_dir(dir) else { return };
        for item in read.flatten() {
            let path = item.path();
            if path.is_dir() {
                if depth < 4 {
                    walk(&path, depth + 1, out);
                }
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if ext != "lnk" && ext != "appref-ms" {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                out.push(AppEntry { name: stem.to_string(), path: path.clone() });
            }
        }
    }
    let mut out = vec![];
    for dir in dirs {
        walk(dir, 0, &mut out);
    }
    out
}

/// 系统默认浏览器的 ProgId（读注册表；读不到返回 None）
#[cfg(windows)]
pub fn default_browser_prog_id() -> Option<String> {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let mut buf = [0u16; 128];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice"),
            w!("ProgId"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return None;
    }
    let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

#[cfg(not(windows))]
pub fn default_browser_prog_id() -> Option<String> {
    None
}

/// 交给模型挑选的名单：去掉卸载/帮助类条目，按名字去重，最多 300 个
pub fn candidates() -> Vec<AppEntry> {
    let mut seen = std::collections::HashSet::new();
    scan(&start_menu_dirs())
        .into_iter()
        .filter(|e| {
            let n = norm(&e.name);
            !SKIP.iter().any(|k| n.contains(&norm(k))) && seen.insert(n)
        })
        .take(300)
        .collect()
}

/// 解析口语里的软件名 → 开始菜单条目
pub fn resolve(query: &str) -> Option<AppEntry> {
    let entries = scan(&start_menu_dirs());
    if is_generic_browser(query) {
        let id = default_browser_prog_id();
        return browser_candidates(id.as_deref())
            .into_iter()
            .find_map(|name| best_match(name, &entries).filter(|e| norm(&e.name) == norm(name)));
    }
    best_match(query, &entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str) -> AppEntry {
        AppEntry { name: name.into(), path: PathBuf::from(format!(r"C:\x\{name}.lnk")) }
    }

    #[test]
    fn matches_alias_and_skips_uninstaller() {
        let list = vec![e("卸载微信"), e("微信"), e("QQ音乐"), e("QQ"), e("Google Chrome")];
        assert_eq!(best_match("微信", &list).unwrap().name, "微信");
        assert_eq!(best_match("WeChat", &list).unwrap().name, "微信");
        assert_eq!(best_match("qq", &list).unwrap().name, "QQ");
        assert_eq!(best_match("谷歌浏览器", &list).unwrap().name, "Google Chrome");
        assert!(best_match("不存在的软件", &list).is_none());
        assert!(best_match("卸载", &list).is_none());
    }

    #[test]
    fn default_browser_comes_first() {
        assert_eq!(browser_candidates(Some("MSEdgeHTM"))[0], "Microsoft Edge");
        assert_eq!(browser_candidates(Some("ChromeHTML"))[0], "Google Chrome");
        assert!(is_generic_browser("浏览器"));
        assert!(!is_generic_browser("微信"));
    }
}
