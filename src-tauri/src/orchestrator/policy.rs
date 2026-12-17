use serde_json::Value;

use super::tool_registry::{self, Risk};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    RequireConfirm,
    Deny(String),
}

/// 授权检查：工具必须存在、参数必须合法、风险等级必须允许。
/// 这是模型输出与系统执行之间的唯一闸门。
pub fn authorize(name: &str, args: &Value) -> Decision {
    let Some(risk) = tool_registry::risk_of(name) else {
        return Decision::Deny(format!("未知工具：{name}"));
    };

    if risk == Risk::Deny {
        return Decision::Deny(format!("该工具被策略禁止：{name}"));
    }

    match tool_registry::validate(name, args) {
        Err(reason) => Decision::Deny(reason),
        Ok(()) => {
            if risk == Risk::Confirm {
                Decision::RequireConfirm
            } else {
                Decision::Allow
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn denies_unknown() {
        assert!(matches!(authorize("os.shell", &json!({})), Decision::Deny(_)));
    }

    #[test]
    fn denies_bad_volume() {
        assert!(matches!(
            authorize("system.volume", &json!({ "value": -1 })),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn allows_known_safe_tool() {
        assert_eq!(
            authorize("file.search", &json!({ "query": "报告" })),
            Decision::Allow
        );
    }
}
