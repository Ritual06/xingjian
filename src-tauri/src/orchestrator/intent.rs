use serde_json::{json, Value};

use super::result::Route;

#[derive(Debug, Clone)]
pub struct ToolCall {
    pub tool: String,
    pub arguments: Value,
    /// 模型主动要求的确认；置 true 时执行器不执行，等 UI 确认能力就绪
    pub requires_confirmation: bool,
}

#[derive(Debug, Clone)]
pub struct Intent {
    pub route: Route,
    pub reply: String,
    pub call: Option<ToolCall>,
    pub candidates: Vec<String>,
}

impl Intent {
    pub fn fixed(call: ToolCall, reply: impl Into<String>) -> Self {
        Self {
            route: Route::Fixed,
            reply: reply.into(),
            call: Some(call),
            candidates: vec![],
        }
    }

    fn clarify(reply: impl Into<String>, candidates: Vec<&str>) -> Self {
        Self {
            route: Route::Clarify,
            reply: reply.into(),
            call: None,
            candidates: candidates.into_iter().map(str::to_string).collect(),
        }
    }

    fn needs_model() -> Self {
        Self {
            route: Route::Model,
            reply: String::new(),
            call: None,
            candidates: vec![],
        }
    }
}

fn call(tool: &str, args: Value) -> ToolCall {
    ToolCall {
        tool: tool.to_string(),
        arguments: args,
        requires_confirmation: false,
    }
}

/// 固定指令解析：命中即直达工具，不加载 Qwen。
/// 规则与 `src/services/mock/mock-command.ts` 保持一致，方便前端预览时对照。
/// 问天气的说法；以「放/播放/听」开头的是点歌（「放一首下雨天」），不算
pub fn weather_day(text: &str) -> Option<u64> {
    const KEYS: [&str; 10] = ["天气", "气温", "几度", "下雨", "下雪", "带伞", "冷不冷", "热不热", "降温", "刮风"];
    if ["放", "播放", "听", "来一首"].iter().any(|p| text.starts_with(p)) || !KEYS.iter().any(|k| text.contains(k)) {
        return None;
    }
    Some(if text.contains("后天") {
        2
    } else if text.contains("明天") || text.contains("明儿") {
        1
    } else {
        0
    })
}

pub fn parse(input: &str) -> Intent {
    let text = input.trim();
    if text.is_empty() {
        return Intent::clarify("没有听清，可以再说一次吗？", vec![]);
    }

    if let Some(day) = weather_day(text) {
        return Intent::fixed(call("weather.get", json!({ "day": day })), "我去看看天气");
    }

    if let Some(request) = text
        .strip_prefix("播放")
        .or_else(|| text.strip_prefix("请播放"))
    {
        if let Some((artist, title)) = request.split_once('《') {
            if let Some((title, detail)) = title.split_once('》') {
                let title = title.trim();
                let artist = artist.trim().trim_end_matches('的').trim();
                let album = match detail.trim() {
                    "" => Some(""),
                    detail => detail
                        .strip_prefix("，专辑")
                        .or_else(|| detail.strip_prefix(", 专辑"))
                        .map(|album| {
                            album
                                .trim()
                                .trim_start_matches('《')
                                .trim_end_matches('》')
                                .trim()
                        })
                        .filter(|album| {
                            !album.is_empty() && !album.contains(['，', ',', '；', ';', '《', '》'])
                        }),
                };
                if !title.is_empty()
                    && !title.contains(['《', '》'])
                    && !artist.contains(['，', ',', '；', ';', '、', '《', '》'])
                {
                    if let Some(album) = album {
                        return Intent::fixed(
                            call(
                                "music.play_track",
                                json!({ "title": title, "artist": artist, "album": album }),
                            ),
                            format!("正在搜索《{title}》"),
                        );
                    }
                }
            }
        }
    }

    // 「播放歌曲夜间巡航」「来一首晴天」：只给歌名时直接走点播，不必等模型。
    if let Some(title) = ["播放歌曲", "请播放歌曲", "播放歌", "放一首", "来一首", "播放一首"]
        .into_iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .map(|t| t.trim().trim_end_matches(['。', '！', '!', '吧']).trim())
    {
        if !title.is_empty()
            && title.chars().count() <= 30
            && !title.contains(['，', ',', '；', ';', '、', '《', '》', '的'])
        {
            return Intent::fixed(
                call("music.play_track", json!({ "title": title, "artist": "", "album": "" })),
                format!("正在搜索《{title}》"),
            );
        }
    }

    if ["，再", ", 再", ",再", "，然后", ",然后", ", 然后", "；", ";"]
        .into_iter()
        .filter_map(|separator| text.split_once(separator))
        .any(|(first, second)| {
            !first.trim().is_empty()
                && ["打开", "启动", "暂停", "继续", "播放", "搜索", "查找", "把", "调"]
                    .into_iter()
                    .any(|verb| second.trim_start().starts_with(verb))
        })
    {
        return Intent::clarify("请把这两项操作分开发送。", vec![]);
    }

    // 搜索优先：出现明确检索动词时按文件名处理，
    // 否则「找暂停记录.txt」会被暂停规则抢走
    if let Some(query) = extract_search_query(text) {
        return Intent::fixed(
            call("file.search", json!({ "query": query })),
            format!("正在搜索「{query}」"),
        );
    }

    // 否定必须显式澄清，不能把「不要暂停」执行成暂停
    if starts_with_negation(text) {
        return Intent::clarify(
            "这句话听起来是否定指令，我不确定你想执行哪个操作。",
            vec!["暂停音乐", "继续播放", "下一首"],
        );
    }

    // 暂停 / 继续 / 切歌
    if text.contains("暂停") || text.contains("停止播放") || text.eq_ignore_ascii_case("pause") {
        return Intent::fixed(call("music.pause", json!({})), "已发送暂停指令");
    }
    if text.contains("继续播放") || text.contains("恢复播放") || text.eq_ignore_ascii_case("resume") {
        return Intent::fixed(call("music.resume", json!({})), "已发送继续播放指令");
    }
    if text.contains("下一首") || text.contains("切歌") || text.eq_ignore_ascii_case("next") {
        return Intent::fixed(call("music.next", json!({})), "已发送下一首指令");
    }
    if text.contains("上一首") || text.contains("前一首") {
        return Intent::fixed(call("music.previous", json!({})), "已发送上一首指令");
    }

    if text.contains("音乐") && text.contains("安静") {
        return Intent::clarify(
            "你想暂停音乐，还是降低系统音量？",
            vec!["暂停音乐".into(), "音量调到 30".into()],
        );
    }

    // 音量：只取第一个连续数字，避免「30 不是 60」被拼成 3060
    if text.contains("音量") || text.contains("声音") {
        let value = ["零成", "一成", "二成", "三成", "四成", "五成", "六成", "七成", "八成", "九成", "十成"]
            .iter()
            .position(|fraction| {
                text.trim_end_matches(['。', '！', '!'])
                    .strip_suffix(fraction)
                    .is_some_and(|prefix| prefix.trim_end().ends_with(['到', '为']))
            })
            .map(|fraction| fraction as i64 * 10);
        return match first_number(text).or(value) {
            Some(v) if (0..=100).contains(&v) => {
                Intent::fixed(call("system.volume", json!({ "value": v })), format!("音量调整到 {v}"))
            }
            Some(v) => Intent::clarify(
                format!("音量 {v} 超出 0-100，想调到多少？"),
                vec!["音量调到 30", "音量调到 60"],
            ),
            None => Intent::clarify("要把音量调到多少？", vec!["音量调到 30", "音量调到 60"]),
        };
    }

    // 打开下载文件夹
    if text.contains("下载") && (text.contains("打开") || text.contains("文件夹")) {
        return Intent::fixed(
            call("app.launch", json!({ "appId": "downloads" })),
            "正在打开下载文件夹",
        );
    }

    // 打开白名单应用
    if text.starts_with("打开") || text.contains("启动") {
        if text.contains("qq音乐") || text.contains("QQ音乐") {
            return Intent::fixed(call("app.launch", json!({ "appId": "qqmusic" })), "正在启动 QQ 音乐");
        }
        if text.contains("记事本") {
            return Intent::fixed(call("app.launch", json!({ "appId": "notepad" })), "正在打开记事本");
        }
        if text.contains("设置") {
            return Intent::fixed(call("app.launch", json!({ "appId": "settings" })), "正在打开系统设置");
        }
    }

    // 「打开微信」「启动浏览器」「帮我打开 QQ」：按名字找已安装的软件
    if let Some(name) = ["帮我打开", "帮我启动", "打开一下", "打开", "启动", "运行"]
        .into_iter()
        .find_map(|p| text.strip_prefix(p))
        .map(|t| t.trim().trim_end_matches(['。', '！', '!', '吧']).trim())
    {
        let looks_like_file = name.contains('.')
            || ["文件", "文档", "报告", "pdf", "PDF", "照片", "图片", "文件夹"].iter().any(|k| name.contains(k));
        if !name.is_empty()
            && name.chars().count() <= 20
            && !looks_like_file
            && !name.contains(['，', ',', '；', ';', '再', '的'])
            && !["然后", "那个", "这个", "一个", "什么"].iter().any(|k| name.contains(k))
        {
            return Intent::fixed(call("app.launch", json!({ "name": name })), format!("正在打开{name}"));
        }
    }

    // 播放「我喜欢」第 N 首：支持阿拉伯数字与中文序数
    if (text.contains("我喜欢") || text.contains("收藏") || text.contains("歌单"))
        && (text.contains("播放") || text.contains("听") || text.contains("来一首"))
    {
        let index = nth_index(text).or_else(|| first_number(text)).unwrap_or(1);
        if index < 1 || index > 5000 {
            return Intent::clarify(format!("第 {index} 首超出范围，换一个？"), vec![]);
        }
        return Intent::fixed(
            call("music.play_liked", json!({ "index": index })),
            format!("正在读取「我喜欢」第 {index} 首，并校验歌曲身份"),
        );
    }

    Intent::needs_model()
}

/// 只认句首的否定词，避免「找不要的文件」被误判
fn starts_with_negation(text: &str) -> bool {
    let t = text
        .trim_start_matches(|c: char| "请帮我你麻烦".contains(c))
        .trim_start();
    ["不要", "别", "不用", "无需", "取消"]
        .iter()
        .any(|m| t.starts_with(m))
}

/// 取第一个连续数字串（不是把全句数字拼起来）。
/// 若数字串紧挨着前面有负号（`-` `－` `−` 或「负」），返回负值；中间有空格则不算负号。
fn first_number(text: &str) -> Option<i64> {
    let mut buf = String::new();
    let mut before: Option<char> = None;
    let mut last: Option<char> = None;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            if buf.is_empty() {
                before = last;
            }
            buf.push(ch);
        } else if !buf.is_empty() {
            break;
        }
        last = Some(ch);
    }
    if buf.is_empty() {
        return None;
    }
    let value: i64 = buf.parse().ok()?;
    let negative = matches!(before, Some('-' | '－' | '−' | '负'));
    Some(if negative { -value } else { value })
}

/// 「第二首」「第 3 首」「第十二首」都能解析
fn nth_index(text: &str) -> Option<i64> {
    let start = text.find('第')?;
    let rest = &text[start + '第'.len_utf8()..];
    let end = rest.find('首').unwrap_or(rest.len());
    let segment = &rest[..end];

    if let Some(n) = first_number(segment) {
        return Some(n);
    }
    chinese_number(segment).map(i64::from)
}

/// 中文数字不是连续码位（二 U+4E8C 在 九 U+4E5D 之后），必须逐个映射
fn chinese_digit(ch: char) -> Option<u32> {
    Some(match ch {
        '零' => 0,
        '一' => 1,
        '二' => 2,
        '三' => 3,
        '四' => 4,
        '五' => 5,
        '六' => 6,
        '七' => 7,
        '八' => 8,
        '九' => 9,
        _ => return None,
    })
}

/// 支持 一…九十九；「十」=10，「十二」=12，「二十三」=23
fn chinese_number(text: &str) -> Option<u32> {
    let mut total = 0u32;
    let mut current = 0u32;
    let mut seen = false;

    for ch in text.chars() {
        if ch == '十' {
            if current == 0 {
                current = 1;
            }
            total += current * 10;
            current = 0;
            seen = true;
        } else if let Some(d) = chinese_digit(ch) {
            current = d;
            seen = true;
        }
    }

    if seen {
        Some(total + current)
    } else {
        None
    }
}

/// 去掉口语前缀与结尾语气词，保留真正的文件名关键词。
/// 不再全局删除「文件」，否则「文件管理器」会被洗成「管理器」。
fn extract_search_query(text: &str) -> Option<String> {
    let strong = ["找", "搜索", "查找", "搜一下"];
    if !strong.iter().any(|k| text.contains(k)) {
        return None;
    }
    // 「打开下载文件夹」是打开目录，不是搜索
    if text.contains("打开") && text.contains("文件夹") && !text.contains("找") {
        return None;
    }

    let mut q = text.to_string();
    for prefix in [
        "请帮我",
        "帮我找一下",
        "帮我找",
        "帮我搜索",
        "帮我查",
        "帮我",
        "麻烦你",
        "能不能",
        "你可以",
    ] {
        if q.starts_with(prefix) {
            q = q[prefix.len()..].to_string();
        }
    }
    for prefix in ["找一下", "搜一下", "查找", "搜索", "找", "搜"] {
        if q.starts_with(prefix) {
            q = q[prefix.len()..].to_string();
        }
    }
    for suffix in ["好吗", "谢谢", "吧", "呢", "一下"] {
        if q.ends_with(suffix) && q.chars().count() > suffix.chars().count() + 1 {
            q = q[..q.len() - suffix.len()].to_string();
        }
    }

    let q = q
        .trim()
        .trim_matches(|c: char| c.is_whitespace() || "，。？！“”\"'、".contains(c))
        .to_string();

    if q.is_empty() {
        None
    } else {
        Some(q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_is_fixed() {
        let i = parse("暂停音乐");
        assert_eq!(i.route, Route::Fixed);
        assert_eq!(i.call.unwrap().tool, "music.pause");
    }

    #[test]
    fn negation_is_not_executed() {
        for text in ["不要暂停音乐", "别暂停", "请帮我不要切歌"] {
            let i = parse(text);
            assert_eq!(i.route, Route::Clarify, "{text}");
            assert!(i.call.is_none(), "{text}");
        }
    }

    #[test]
    fn search_wins_over_music_keyword() {
        let i = parse("找暂停记录.txt");
        assert_eq!(i.route, Route::Fixed);
        let call = i.call.unwrap();
        assert_eq!(call.tool, "file.search");
        assert_eq!(call.arguments["query"], "暂停记录.txt");
    }

    #[test]
    fn explicit_track_request_preserves_title_and_album() {
        let open = parse("打开微信").call.expect("open app");
        assert_eq!(open.tool, "app.launch");
        assert_eq!(open.arguments["name"], "微信");
        assert_eq!(parse("帮我打开浏览器").call.expect("browser").arguments["name"], "浏览器");
        assert!(parse("打开写纯文本的那个软件").call.is_none(), "描述性说法交给模型");
        assert!(parse("打开实验报告").call.is_none_or(|c| c.tool != "app.launch"));

        let bare = parse("播放歌曲夜间巡航");
        let bare_call = bare.call.expect("bare title");
        assert_eq!(bare_call.tool, "music.play_track");
        assert_eq!(bare_call.arguments["title"], "夜间巡航");
        assert!(parse("来一首周杰伦的稻香").call.is_none_or(|c| c.tool != "music.play_track" || c.arguments["title"] != "周杰伦的稻香"));

        let intent = parse("播放周杰伦《晴天》，专辑叶惠美");
        assert_eq!(intent.route, Route::Fixed);
        let call = intent.call.unwrap();
        assert_eq!(call.tool, "music.play_track");
        assert_eq!(
            call.arguments,
            json!({"title": "晴天", "artist": "周杰伦", "album": "叶惠美"})
        );
    }

    #[test]
    fn search_keeps_real_words() {
        let i = parse("找文件管理器的设置");
        assert_eq!(i.call.unwrap().arguments["query"], "文件管理器的设置");
    }

    #[test]
    fn ambiguous_or_compound_music_commands_do_not_dispatch() {
        for text in ["把音乐暂停，再打开记事本", "先让音乐安静一下"] {
            let intent = parse(text);
            assert_eq!(intent.route, Route::Clarify, "{text}");
            assert!(intent.call.is_none());
        }
    }

    #[test]
    fn volume_needs_number() {
        assert_eq!(weather_day("今天的天气"), Some(0));
        assert_eq!(weather_day("明天会下雨吗"), Some(1));
        assert_eq!(weather_day("后天冷不冷"), Some(2));
        assert_eq!(weather_day("放一首下雨天"), None);
        assert_eq!(weather_day("打开微信"), None);
        assert_eq!(parse("今天天气怎么样").call.unwrap().tool, "weather.get");

        let i = parse("音量调低一点");
        assert_eq!(i.route, Route::Clarify);
        assert_eq!(i.candidates.len(), 2);
    }

    #[test]
    fn volume_takes_first_number_only() {
        let i = parse("音量调到30，不是60");
        assert_eq!(i.call.unwrap().arguments["value"], 30);
    }

    #[test]
    fn liked_first_song() {
        let i = parse("播放我喜欢的第一首");
        let call = i.call.unwrap();
        assert_eq!(call.tool, "music.play_liked");
        assert_eq!(call.arguments["index"], 1);
    }

    #[test]
    fn liked_chinese_ordinal() {
        let i = parse("播放我喜欢的第二首");
        assert_eq!(i.call.unwrap().arguments["index"], 2);

        let i = parse("播放我喜欢的第十二首");
        assert_eq!(i.call.unwrap().arguments["index"], 12);
    }

    #[test]
    fn liked_arabic_ordinal() {
        let i = parse("播放我喜欢的第 7 首");
        assert_eq!(i.call.unwrap().arguments["index"], 7);
    }

    #[test]
    fn search_query_cleaned() {
        let i = parse("帮我找一下人工智能数学基础报告吧");
        assert_eq!(i.call.unwrap().arguments["query"], "人工智能数学基础报告");
    }

    #[test]
    fn complex_goes_to_model() {
        assert_eq!(parse("帮我把上周的会议记录整理一下").route, Route::Model);
    }

    #[test]
    fn volume_negative_number_is_clarified() {
        for text in ["音量调到-1", "音量调到－5", "音量调到负10"] {
            let i = parse(text);
            assert_eq!(i.route, Route::Clarify, "{text}");
            assert!(i.call.is_none(), "{text}");
        }
    }

    #[test]
    fn volume_hyphen_after_number_is_not_sign() {
        let i = parse("音量调到30-40");
        assert_eq!(i.route, Route::Fixed);
        assert_eq!(i.call.unwrap().arguments["value"], 30);
    }

    #[test]
    fn volume_spaced_hyphen_is_not_sign() {
        let i = parse("音量 - 20");
        assert_eq!(i.route, Route::Fixed);
        assert_eq!(i.call.unwrap().arguments["value"], 20);
    }

    #[test]
    fn liked_negative_index_is_clarified() {
        let i = parse("播放我喜欢的第-3首");
        assert_eq!(i.route, Route::Clarify);
        assert!(i.call.is_none());
    }
}
