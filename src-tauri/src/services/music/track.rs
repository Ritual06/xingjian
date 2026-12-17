use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

use crate::models::NowPlaying;
use crate::orchestrator::result::ToolResult;

const TOOL: &str = "music.play_track";

#[derive(Deserialize)]
struct CatalogResponse {
    code: i64,
    data: Option<CatalogData>,
}

#[derive(Deserialize)]
struct CatalogData {
    song: SongResults,
}

#[derive(Deserialize)]
struct SongResults {
    list: Vec<Song>,
}

#[derive(Deserialize)]
struct Song {
    songid: u32,
    songname: String,
    singer: Vec<Singer>,
    albumname: String,
    #[serde(rename = "type")]
    kind: u32,
}

#[derive(Deserialize)]
struct Singer {
    name: String,
}

impl Song {
    fn artist(&self) -> String {
        self.singer
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join("/")
    }

    fn label(&self) -> String {
        format!("{} · {} · {}", self.songname, self.artist(), self.albumname)
    }

    /// 客户端上报与目录写法常不一致（「(Inst.)」对「(纯音乐)」、「牛尾憲輔 (agraph)」对「牛尾憲輔」），
    /// 所以比主歌名（去掉括号段）+ 任一歌手互相包含，不再要求逐字相等与专辑一致。
    fn matches_playing(&self, now: &NowPlaying) -> bool {
        let base = |s: &str| norm(&strip_brackets(s));
        let (want, got) = (base(&self.songname), base(&now.title));
        let artist_now = norm(&now.artist);
        now.state == "playing"
            && !want.is_empty()
            && want == got
            && self.singer.iter().any(|s| {
                let n = norm(&strip_brackets(&s.name));
                !n.is_empty() && artist_now.contains(&n)
            })
    }
}

pub async fn play_track(args: &Value) -> ToolResult {
    let field = |key: &str| args[key].as_str().unwrap_or_default().trim();
    let (title, artist, album, version) = (
        field("title"),
        field("artist"),
        field("album"),
        field("version"),
    );
    if super::now_playing().await.source == "none" {
        return ToolResult::failed(TOOL, "QQ 音乐好像还没开，先打开它随便放一首，我再帮你点歌～");
    }
    let query = format!("{title} {artist}");
    let catalog = match search(query.trim()).await {
        Ok(list) => list,
        Err(error) => return ToolResult::failed(TOOL, error),
    };
    // 保留 QQ 音乐目录的相关度顺序；按「歌名完全一致 > 歌名包含（括号别名、Inst./Live 等后缀）」分档
    let mut scored = catalog
        .into_iter()
        .filter(|song| {
            song.songid != 0
                && song.kind == 0
                && (artist.is_empty() || artist_matches(song, artist))
                && (album.is_empty() || song.albumname.to_lowercase().contains(&album.to_lowercase()))
                && (version.is_empty()
                    || song.songname.to_lowercase().contains(&version.to_lowercase())
                    || song.albumname.to_lowercase().contains(&version.to_lowercase()))
        })
        .filter_map(|song| title_score(&song.songname, title).map(|score| (score, song)))
        .collect::<Vec<_>>();
    let mut seen = std::collections::HashSet::new();
    scored.retain(|(_, song)| seen.insert(song.songid));
    let Some(best) = scored.iter().map(|(score, _)| *score).max() else {
        clear_pending();
        return ToolResult::failed(
            TOOL,
            format!("唔，没找到《{title}》……告诉我是谁唱的，我再找找？"),
        );
    };
    let matches: Vec<Song> = scored
        .into_iter()
        .filter(|(score, _)| *score == best)
        .map(|(_, song)| song)
        .collect();
    // 多个同名：直接播目录里最相关的一首，其余记下来，用户说「要黄龄的」即可换
    let song = &matches[0];
    // 只提其他版本的歌手名（最多 2 个），完整候选留在证据里，不往对话里堆
    let mut other_artists: Vec<String> = Vec::new();
    for s in matches.iter().skip(1) {
        let name = s.singer.first().map(|x| x.name.clone()).unwrap_or_default();
        if !name.is_empty() && name != song.artist() && !other_artists.contains(&name) {
            other_artists.push(name);
        }
    }
    if matches.len() > 1 {
        remember_pending(title, &matches);
    } else {
        clear_pending();
    }
    let alt_hint = match other_artists.as_slice() {
        [] => String::new(),
        [a] => format!(" 还有{a}唱的版本，想换就说「要{a}的」。"),
        [a, b, ..] => format!(" 还有{a}、{b}等人的版本，想换就说「要{a}的」。"),
    };
    let candidates: Vec<String> = matches.iter().take(6).map(Song::label).collect();
    let name = {
        let short = strip_brackets(&song.songname).trim().to_string();
        if short.is_empty() { song.songname.clone() } else { short }
    };
    let singer = song.singer.first().map(|x| x.name.as_str()).unwrap_or("");

    let before = super::now_playing().await;
    if song.matches_playing(&before) {
        return ToolResult::success(TOOL, format!("正在放的就是《{name}》呀～{alt_hint}"))
            .with_evidence(candidates);
    }
    let id = song.songid;
    match tokio::task::spawn_blocking(move || dispatch(id)).await {
        Ok(Ok(())) => {}
        Ok(Err(message)) => return ToolResult::failed(TOOL, message),
        Err(error) => return ToolResult::failed(TOOL, format!("点播线程异常：{error}")),
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    let mut observed = None;
    loop {
        let now = super::now_playing().await;
        if song.matches_playing(&now) {
            if observed.is_some_and(|position| now.position_ms > position) {
                return ToolResult::success(TOOL, format!("好～{singer}的《{name}》放上啦。{alt_hint}").trim_end().to_string())
                    .with_evidence(vec![
                        format!("候选：{}", candidates.join("；")),
                        format!("requested songid: {id}"),
                        format!(
                            "before: {} · {} · {}",
                            before.title, before.artist, before.state
                        ),
                        format!("WinRT: {} · playing · {}ms", song.label(), now.position_ms),
                    ]);
            }
            observed = Some(now.position_ms);
        } else {
            observed = None;
        }
        if tokio::time::Instant::now() >= deadline {
            return ToolResult::unverified(
                TOOL,
                format!("我让 QQ 音乐放《{name}》了，但还没听到它开始播，你看一眼？"),
            )
            .with_evidence(vec![format!("目标：{}", song.label()), format!("当前：{} · {} · {}", now.title, now.artist, now.state)]);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// 去掉 () （） [] 【】 里的内容
fn strip_brackets(s: &str) -> String {
    let mut depth = 0u32;
    s.chars()
        .filter(|c| match c {
            '(' | '（' | '[' | '【' => {
                depth += 1;
                false
            }
            ')' | '）' | ']' | '】' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect()
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !"·・-_'’\"“”".contains(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// 2 = 歌名完全一致；1 = 歌名包含所说的名字（如「Night Crusing(夜间巡航) (Inst.)」包含「夜间巡航」）
fn title_score(songname: &str, title: &str) -> Option<u8> {
    let (name, want) = (norm(songname), norm(title));
    if want.is_empty() {
        None
    } else if name == want {
        Some(2)
    } else if name.contains(&want) {
        Some(1)
    } else {
        None
    }
}

fn artist_matches(song: &Song, artist: &str) -> bool {
    let want = norm(artist);
    !want.is_empty()
        && (norm(&song.artist()) == want
            || song.singer.iter().any(|s| {
                let n = norm(&s.name);
                n == want || n.contains(&want) || want.contains(&n)
            }))
}

/// 最近一次同名多版本的点播：歌名 + 各候选的歌手，供追问「要黄龄的」使用
struct Pending {
    title: String,
    artists: Vec<Vec<String>>,
    at: std::time::Instant,
}

static PENDING: std::sync::Mutex<Option<Pending>> = std::sync::Mutex::new(None);

fn remember_pending(title: &str, songs: &[Song]) {
    if let Ok(mut guard) = PENDING.lock() {
        *guard = Some(Pending {
            title: title.to_string(),
            artists: songs
                .iter()
                .map(|s| s.singer.iter().map(|x| x.name.clone()).collect())
                .collect(),
            at: std::time::Instant::now(),
        });
    }
}

fn clear_pending() {
    if let Ok(mut guard) = PENDING.lock() {
        *guard = None;
    }
}

/// 追问换版本：「黄龄的」「要黄龄的」「换成黄龄唱的」「黄龄那个」。
/// 只有 5 分钟内有同名多版本、且说出的名字是其中某个候选歌手时才命中，返回点播参数。
pub fn followup(text: &str) -> Option<Value> {
    let guard = PENDING.lock().ok()?;
    let pending = guard.as_ref()?;
    if pending.at.elapsed() > Duration::from_secs(300) {
        return None;
    }
    let mut who = text.trim().trim_end_matches(['。', '！', '!', '吧', '呢']).trim();
    for prefix in ["我要", "要", "换成", "换", "放", "播放", "是"] {
        who = who.strip_prefix(prefix).unwrap_or(who).trim();
    }
    for suffix in ["的那首", "那首", "那个", "唱的", "版本", "版", "的"] {
        who = who.strip_suffix(suffix).unwrap_or(who).trim();
    }
    let want = norm(who);
    if want.is_empty() || want.chars().count() > 20 {
        return None;
    }
    let hit = pending
        .artists
        .iter()
        .flatten()
        .find(|name| norm(name) == want)?;
    Some(serde_json::json!({ "title": pending.title, "artist": hit, "album": "" }))
}

async fn search(query: &str) -> Result<Vec<Song>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("无法初始化 QQ 音乐搜索：{e}"))?;
    let mut response = client
        .get("https://c.y.qq.com/soso/fcgi-bin/client_search_cp")
        .header("Referer", "https://y.qq.com/")
        .query(&[("format", "json"), ("p", "1"), ("n", "20"), ("w", query)])
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("QQ 音乐搜索失败：{}", e.without_url()))?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("无法读取 QQ 音乐搜索结果：{}", e.without_url()))?
    {
        if bytes.len() + chunk.len() > 2_000_000 {
            return Err("QQ 音乐搜索结果超出大小限制".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let result: CatalogResponse =
        serde_json::from_slice(&bytes).map_err(|_| "QQ 音乐搜索结果格式异常".to_string())?;
    match result.data {
        Some(data) if result.code == 0 => Ok(data.song.list),
        _ => Err(format!("QQ 音乐目录未返回结果（状态码 {}）", result.code)),
    }
}

#[cfg(windows)]
fn dispatch(id: u32) -> Result<(), String> {
    use std::os::windows::ffi::OsStringExt;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| format!("无法枚举 QQ 音乐进程：{e}"))?;
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut candidates = Vec::new();
    let mut next = unsafe { Process32FirstW(snapshot, &mut entry) };
    while next.is_ok() {
        let end = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case("QQMusic.exe") {
            candidates.push(entry.th32ProcessID);
        }
        next = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    let _ = unsafe { CloseHandle(snapshot) };
    let [pid] = candidates.as_slice() else {
        return Err("请确保只有一个 QQ 音乐客户端进程在运行".into());
    };
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, *pid) }
        .map_err(|e| format!("无法读取 QQ 音乐进程：{e}"))?;
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    let resolved = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    resolved.map_err(|e| format!("无法定位 QQ 音乐客户端：{e}"))?;
    let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&path[..len as usize]));
    if !path.is_absolute()
        || !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("QQMusic.exe"))
    {
        return Err("QQ 音乐客户端路径无效".into());
    }
    let mut command = std::process::Command::new(path);
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
        .arg("/playbysongid")
        .arg(format!("cmd_count==1&&id_0=={id}&&songtype_0==0"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("无法发送 QQ 音乐点播命令：{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(name: &str, singers: &[&str]) -> Song {
        Song {
            songid: 1,
            songname: name.into(),
            singer: singers.iter().map(|n| Singer { name: (*n).into() }).collect(),
            albumname: String::new(),
            kind: 0,
        }
    }

    #[test]
    fn title_score_accepts_alias_and_suffix() {
        assert_eq!(title_score("月亮之下", "月亮之下"), Some(2));
        assert_eq!(title_score("Night Crusing(夜间巡航) (Inst.)", "夜间巡航"), Some(1));
        assert_eq!(title_score("稻香", "晴天"), None);
    }

    #[test]
    fn playing_match_tolerates_client_metadata() {
        let s = song("Night Crusing(夜间巡航) (纯音乐)", &["牛尾憲輔"]);
        let now = NowPlaying {
            title: "Night Crusing(夜间巡航) (Inst.)".into(),
            artist: "牛尾憲輔 (agraph)".into(),
            album: "ピンポン OST".into(),
            state: "playing".into(),
            ..Default::default()
        };
        assert!(s.matches_playing(&now));
        let other = NowPlaying { title: "稻香".into(), artist: "周杰伦".into(), state: "playing".into(), ..Default::default() };
        assert!(!s.matches_playing(&other));
    }

    #[test]
    fn followup_picks_listed_artist_only() {
        remember_pending("月亮之下", &[song("月亮之下", &["宗鹏"]), song("月亮之下", &["黄龄", "邓典"])]);
        let args = followup("黄龄的").expect("follow-up");
        assert_eq!(args["title"], "月亮之下");
        assert_eq!(args["artist"], "黄龄");
        assert!(followup("要邓典唱的").is_some());
        assert!(followup("周杰伦的").is_none());
        assert!(followup("打开记事本").is_none());
        clear_pending();
        assert!(followup("黄龄的").is_none());
    }
}

#[cfg(not(windows))]
fn dispatch(_: u32) -> Result<(), String> {
    Err("QQ 音乐点播仅支持 Windows".into())
}
