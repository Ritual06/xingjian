use serde_json::Value;

/// 工具风险等级：safe 直接执行，confirm 需要用户确认，deny 永不执行
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Safe,
    Confirm,
    Deny,
}

pub struct ToolSpec {
    pub name: &'static str,
    pub risk: Risk,
    pub params: &'static str,
    pub description: &'static str,
}

/// 工具白名单 — 模型只能输出这里列出的名称与参数。
/// 新增工具必须同时更新 policy 校验与文档，不能只加名字。
pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "music.play_liked",
        risk: Risk::Safe,
        params: "index: 1..=5000",
        description: "播放「我喜欢」歌单第 index 首，需要客户端回读验证",
    },
    ToolSpec {
        name: "music.play_track",
        risk: Risk::Safe,
        params: "title, artist?, album?, version?",
        description: "按歌曲身份定点播放",
    },
    ToolSpec {
        name: "music.pause",
        risk: Risk::Safe,
        params: "—",
        description: "暂停播放",
    },
    ToolSpec {
        name: "music.resume",
        risk: Risk::Safe,
        params: "—",
        description: "继续播放",
    },
    ToolSpec {
        name: "music.next",
        risk: Risk::Safe,
        params: "—",
        description: "下一首",
    },
    ToolSpec {
        name: "music.previous",
        risk: Risk::Safe,
        params: "—",
        description: "上一首",
    },
    ToolSpec {
        name: "file.search",
        risk: Risk::Safe,
        params: "query, extension?, modified_after?, limit?",
        description: "Everything 文件搜索",
    },
    ToolSpec {
        name: "file.reveal",
        risk: Risk::Safe,
        params: "id（上一轮搜索产生的临时 ID）",
        description: "在资源管理器中定位文件",
    },
    ToolSpec {
        name: "app.launch",
        // 只允许白名单程序，启动本身不破坏数据，无需二次确认；
        // 真正会影响数据的操作（删除/覆盖/关机）才走 Confirm
        risk: Risk::Safe,
        params: "appId（白名单）",
        description: "启动白名单应用",
    },
    ToolSpec {
        name: "system.volume",
        risk: Risk::Safe,
        params: "value: 0..=100",
        description: "调整系统音量",
    },
    ToolSpec {
        name: "weather.get",
        // 只读、只把设置里的城市名发给 Open-Meteo；设置里可整体关掉
        risk: Risk::Safe,
        params: "day: 0..=2（今天/明天/后天）",
        description: "查天气（联网，Open-Meteo）",
    },
];

/// 只允许这些应用被启动，避免变成任意程序执行器
pub const ALLOWED_APPS: &[&str] = &["qqmusic", "downloads", "explorer", "notepad", "settings"];

pub fn find(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|t| t.name == name)
}

pub fn risk_of(name: &str) -> Option<Risk> {
    find(name).map(|t| t.risk)
}

/// 参数结构校验：类型、范围、长度。校验失败要给出可读原因。
pub fn validate(name: &str, args: &Value) -> Result<(), String> {
    let obj = args
        .as_object()
        .ok_or_else(|| "参数必须是 JSON 对象".to_string())?;

    match name {
        "music.play_liked" => {
            let index = obj
                .get("index")
                .and_then(Value::as_u64)
                .ok_or_else(|| "缺少 index（整数，从 1 开始）".to_string())?;
            if !(1..=5000).contains(&index) {
                return Err(format!("index 超出范围：{index}"));
            }
        }
        "music.play_track" => {
            let title = obj
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if title.is_empty() || title.chars().count() > 120 {
                return Err("title 必须为 1..=120 字符".into());
            }
            for key in ["artist", "album", "version"] {
                if let Some(value) = obj.get(key) {
                    if !value.is_null()
                        && !value
                            .as_str()
                            .is_some_and(|text| text.trim().chars().count() <= 120)
                    {
                        return Err(format!("{key} 必须为不超过 120 字符的字符串"));
                    }
                }
            }
        }
        "music.pause" | "music.resume" | "music.next" | "music.previous" => {}
        "file.search" => {
            let query = obj
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if query.is_empty() || query.chars().count() > 200 {
                return Err("query 必须为 1..=200 字符".into());
            }
        }
        "file.reveal" => {
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if id.is_empty() {
                return Err("缺少文件结果 ID".into());
            }
        }
        "app.launch" => {
            // 两种形式：白名单 appId，或按名字在开始菜单里找（只打开已登记的快捷方式）
            let name = obj.get("name").and_then(Value::as_str).map(str::trim).unwrap_or_default();
            if !name.is_empty() {
                if name.chars().count() > 40 || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
                    return Err(format!("软件名不合法：{name}"));
                }
            } else {
                let app = obj
                    .get("appId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                if !ALLOWED_APPS.contains(&app) {
                    return Err(format!("应用不在白名单内：{app}"));
                }
            }
        }
        "system.volume" => {
            let v = obj
                .get("value")
                .and_then(Value::as_i64)
                .ok_or_else(|| "缺少 value（0-100）".to_string())?;
            if !(0..=100).contains(&v) {
                return Err(format!("音量超出范围：{v}"));
            }
        }
        "weather.get" => {
            let day = obj.get("day").and_then(Value::as_i64).unwrap_or(0);
            if !(0..=2).contains(&day) {
                return Err(format!("只能查今天到后天：day={day}"));
            }
        }
        other => return Err(format!("未知工具：{other}")),
    }

    // 通用防线：任何参数都不允许夹带命令行片段
    let raw = serde_json::to_string(args).unwrap_or_default().to_lowercase();
    const FORBIDDEN: &[&str] = &["powershell", "cmd /c", "cmd.exe", "&&", "||", "|", ";rm", "del /"];
    if let Some(bad) = FORBIDDEN.iter().find(|p| raw.contains(**p)) {
        return Err(format!("参数包含不允许的片段：{bad}"));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_unknown_tool() {
        assert!(validate("system.exec", &json!({})).is_err());
    }

    #[test]
    fn validates_volume_range() {
        assert!(validate("system.volume", &json!({ "value": 30 })).is_ok());
        assert!(validate("system.volume", &json!({ "value": 101 })).is_err());
    }

    #[test]
    fn blocks_command_injection() {
        let err = validate("file.search", &json!({ "query": "报告 && powershell -c calc" }));
        assert!(err.is_err());
    }
}
