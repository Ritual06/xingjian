use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 工具执行状态：success / failed 之外必须有 unverified / denied，
/// 避免把「没有验证」包装成「已完成」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    Success,
    Failed,
    Unverified,
    Denied,
    Pending,
}

impl ToolStatus {
    /// 稳定的字符串形式：事件负载与日志都用它，避免 Debug 输出变动影响前端
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Unverified => "unverified",
            Self::Denied => "denied",
            Self::Pending => "pending",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub status: ToolStatus,
    pub tool: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

impl ToolResult {
    pub fn new(status: ToolStatus, tool: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            tool: tool.into(),
            message: message.into(),
            evidence: None,
            data: None,
            elapsed_ms: None,
        }
    }

    pub fn success(tool: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ToolStatus::Success, tool, message)
    }

    pub fn failed(tool: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ToolStatus::Failed, tool, message)
    }

    pub fn unverified(tool: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ToolStatus::Unverified, tool, message)
    }

    pub fn denied(tool: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ToolStatus::Denied, tool, message)
    }

    pub fn with_evidence(mut self, evidence: Vec<String>) -> Self {
        self.evidence = Some(evidence);
        self
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn with_elapsed(mut self, ms: u64) -> Self {
        self.elapsed_ms = Some(ms);
        self
    }
}

/// 指令路由：fixed 表示由规则直达工具，未加载模型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    Fixed,
    Model,
    Clarify,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandOutcome {
    pub route: Route,
    pub input: String,
    pub reply: String,
    /// 后端权威回合标识：生命周期事件与工具结果都用它绑定归属（Q05）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<ToolResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<String>>,
}

impl CommandOutcome {
    pub fn new(route: Route, input: impl Into<String>, reply: impl Into<String>) -> Self {
        Self {
            route,
            input: input.into(),
            reply: reply.into(),
            command_id: None,
            result: None,
            candidates: None,
        }
    }

    pub fn with_result(mut self, result: ToolResult) -> Self {
        self.reply = result.message.clone();
        self.result = Some(result);
        self
    }

    pub fn with_candidates(mut self, list: Vec<String>) -> Self {
        self.candidates = Some(list);
        self
    }

    pub fn with_command_id(mut self, id: impl Into<String>) -> Self {
        self.command_id = Some(id.into());
        self
    }
}
