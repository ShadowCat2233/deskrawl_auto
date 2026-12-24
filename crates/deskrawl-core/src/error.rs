use serde::Serialize;

/// 规则文档的一条校验或编译错误，带 JSON 路径。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{path}：{message}")]
pub struct RuleError {
    /// JSON 路径，如 `rules[3].stats[1].value2`；文档本身为 `$`。
    pub path: String,
    /// 简体中文说明。
    pub message: String,
}

impl RuleError {
    /// 构造错误。
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}
