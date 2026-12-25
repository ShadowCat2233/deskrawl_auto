use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use deskrawl_core::RuleError;
use deskrawl_store::StoreError;
use serde_json::{Map, Value, json};

/// 应用层错误；经 [`IntoResponse`] 转换为 `docs/api.md` 第 5 节的错误响应。
///
/// 响应中的 `message` 是每个 code 的固定文案；具体原因放在顶层 `detail` 字段，
/// 规则校验错误放在顶层 `errors` 字段。
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum AppError {
    /// 请求字段缺失或取值不符合要求。
    #[error("请求格式无效：{0}")]
    InvalidRequest(String),
    /// 规则（或规则文档）校验失败。
    #[error("规则校验失败（{} 处错误）", .0.len())]
    RuleInvalid(Vec<RuleError>),
    /// 请求的对象不存在。
    #[error("资源不存在：{0}")]
    NotFound(String),
    /// `expected_revision` 不符，或文档版本过新、禁止覆盖。
    #[error("文档冲突：{0}")]
    Conflict(String),
    /// 已有耗时操作在运行。
    #[error("当前操作尚未完成，请稍候。")]
    Busy,
    /// 尚未连接游戏，或还没有快照与枚举目录。
    #[error("尚未连接游戏，或还没有读取到快照。")]
    NotConnected,
    /// 功能已关闭（离线时的远程来源、无窗口模式下的窗口操作）。
    #[error("该功能已关闭：{0}")]
    Disabled(String),
    /// 游戏访问失败。
    #[error("游戏访问失败：{0}")]
    Game(String),
    /// 已连接的游戏进程退出。
    #[error("游戏进程已退出（PID {pid}）")]
    GameLost {
        /// 原进程 PID。
        pid: u32,
    },
    /// 其他内部错误（存储读写失败等）。
    #[error("内部错误：{0}")]
    Internal(String),
    /// 当前是在线角色，而设置未允许对在线角色写入。
    #[error("当前是在线角色，设置中未允许对在线角色写入。")]
    OnlineCharacter,
    /// 请求所依据的快照不是当前快照。
    #[error("快照已更新：{0}")]
    StaleSnapshot(String),
    /// 写操作无法开始（写入结构不可用、读取前置状态失败等）。
    #[error("写操作失败：{0}")]
    WriteFailed(String),
    /// 本数据目录中第一次 `apply` 必须恰好一项。
    #[error("第一次应用只允许一项（实际 {0} 项）")]
    FirstApplySingle(usize),
    /// 本数据目录中第一次仓库搬运必须只含一个搬运步骤。
    #[error("首次仓库搬运只允许单步搬运（本次计划 {0} 个搬运步骤）")]
    FirstTransferSingle(usize),
    /// 没有可安装的新版本（尚未检查、已是最新或最新版本不可安装）。
    #[error("没有可安装的更新：{0}")]
    NoUpdate(String),
    /// 尚未登录 Steam，或会话已失效。
    #[error("需要登录 Steam：{0}")]
    SteamLoginRequired(String),
    /// `expected_total` 与重新计算的预览不一致。
    #[error("预览已过期：{0}")]
    StalePreview(String),
    /// Steam 请求失败（网络、非预期状态码、无法解析或被 Steam 拒绝）。
    #[error("Steam 请求失败：{0}")]
    SteamFailed(String),
    /// Steam 返回 429 后的退避期内。
    #[error("Steam 请求过于频繁，请 {0} 秒后再试")]
    SteamRateLimited(u64),
    /// Steam 功能的前置步骤未完成：尚未读取库存或挂单列表，或无法确定游戏的 AppID。
    #[error("Steam 前置步骤未完成：{0}")]
    SteamNotReady(String),
}

impl AppError {
    /// HTTP 状态码。
    pub fn status(&self) -> StatusCode {
        match self {
            Self::InvalidRequest(_)
            | Self::RuleInvalid(_)
            | Self::FirstApplySingle(_)
            | Self::FirstTransferSingle(_) => StatusCode::BAD_REQUEST,
            Self::OnlineCharacter => StatusCode::FORBIDDEN,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Conflict(_)
            | Self::Busy
            | Self::NotConnected
            | Self::StaleSnapshot(_)
            | Self::NoUpdate(_)
            | Self::SteamLoginRequired(_)
            | Self::StalePreview(_)
            | Self::SteamNotReady(_) => StatusCode::CONFLICT,
            Self::Disabled(_) => StatusCode::GONE,
            Self::SteamFailed(_) => StatusCode::BAD_GATEWAY,
            Self::SteamRateLimited(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::Game(_) | Self::GameLost { .. } | Self::Internal(_) | Self::WriteFailed(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }

    /// 机器可读的错误码。
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::RuleInvalid(_) => "rule_invalid",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Busy => "busy",
            Self::NotConnected => "not_connected",
            Self::Disabled(_) => "disabled",
            Self::Game(_) | Self::GameLost { .. } | Self::Internal(_) => "internal",
            Self::OnlineCharacter => "online_character",
            Self::StaleSnapshot(_) => "stale_snapshot",
            Self::WriteFailed(_) => "write_failed",
            Self::FirstApplySingle(_) => "first_apply_single",
            Self::FirstTransferSingle(_) => "first_transfer_single",
            Self::NoUpdate(_) => "no_update",
            Self::SteamLoginRequired(_) => "steam_login_required",
            Self::StalePreview(_) => "stale_preview",
            Self::SteamFailed(_) => "steam_failed",
            Self::SteamRateLimited(_) => "steam_rate_limited",
            Self::SteamNotReady(_) => "steam_not_ready",
        }
    }

    /// 每个错误码的固定中文文案。
    pub fn fixed_message(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "请求格式无效。",
            Self::RuleInvalid(_) => "规则校验失败。",
            Self::NotFound(_) => "资源不存在。",
            Self::Conflict(_) => "文档已被修改或无法写入，请刷新后重试。",
            Self::Busy => "当前操作尚未完成，请稍候。",
            Self::NotConnected => "尚未连接游戏，或还没有读取到快照。",
            Self::Disabled(_) => "该功能已关闭。",
            Self::Game(_) | Self::GameLost { .. } | Self::Internal(_) => "内部错误。",
            Self::OnlineCharacter => "当前是在线角色，设置中未允许对在线角色写入。",
            Self::StaleSnapshot(_) => "快照已更新，请先查看最新的预览。",
            Self::WriteFailed(_) => "写操作失败。",
            Self::FirstApplySingle(_) => "第一次应用只允许一项，成功后才允许批量。",
            Self::FirstTransferSingle(_) => {
                "首次仓库搬运只允许单步搬运，成功一次后才允许批量搬运。"
            }
            Self::NoUpdate(_) => "没有可安装的更新。",
            Self::SteamLoginRequired(_) => "需要登录 Steam。",
            Self::StalePreview(_) => "预览已过期，请重新预览后再确认。",
            Self::SteamFailed(_) => "Steam 请求失败。",
            Self::SteamRateLimited(_) => "Steam 请求过于频繁，请稍后再试。",
            Self::SteamNotReady(_) => "请先读取 Steam 库存或挂单列表（并确认能找到游戏安装目录）。",
        }
    }

    fn extra(&self) -> Map<String, Value> {
        let mut extra = Map::new();
        match self {
            Self::RuleInvalid(errors) => {
                extra.insert("errors".to_owned(), json!(errors));
            }
            Self::Busy | Self::NotConnected | Self::OnlineCharacter => {}
            Self::GameLost { .. } | Self::FirstApplySingle(_) | Self::FirstTransferSingle(_) => {
                extra.insert("detail".to_owned(), Value::String(self.to_string()));
            }
            Self::SteamRateLimited(secs) => {
                extra.insert("detail".to_owned(), Value::String(self.to_string()));
                extra.insert("retry_after".to_owned(), json!(secs));
            }
            Self::SteamLoginRequired(detail)
            | Self::StalePreview(detail)
            | Self::SteamFailed(detail)
            | Self::SteamNotReady(detail) => {
                extra.insert("detail".to_owned(), Value::String(detail.clone()));
            }
            Self::InvalidRequest(detail)
            | Self::NotFound(detail)
            | Self::Conflict(detail)
            | Self::Disabled(detail)
            | Self::Game(detail)
            | Self::Internal(detail)
            | Self::StaleSnapshot(detail)
            | Self::WriteFailed(detail)
            | Self::NoUpdate(detail) => {
                extra.insert("detail".to_owned(), Value::String(detail.clone()));
            }
        }
        extra
    }

    /// 存储层错误：版本过新或禁止覆盖视为冲突，内容无效视为请求错误，其余为内部错误。
    pub fn from_store(error: StoreError) -> Self {
        match error {
            StoreError::TooNew { .. } | StoreError::WriteRefused { .. } => {
                Self::Conflict(error.to_string())
            }
            StoreError::InvalidDocument { .. }
            | StoreError::InvalidLogQuery { .. }
            | StoreError::InvalidReceiptId
            | StoreError::InvalidReceiptQuery { .. } => Self::InvalidRequest(error.to_string()),
            other => Self::Internal(other.to_string()),
        }
    }
}

impl From<StoreError> for AppError {
    fn from(error: StoreError) -> Self {
        Self::from_store(error)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        deskrawl_http::error_response(
            self.status(),
            self.code(),
            self.fixed_message(),
            self.extra(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskrawl_store::DocumentKind;

    #[test]
    fn codes_and_statuses_follow_contract() {
        let cases = [
            (
                AppError::InvalidRequest(String::new()),
                400,
                "invalid_request",
            ),
            (AppError::RuleInvalid(Vec::new()), 400, "rule_invalid"),
            (AppError::NotFound(String::new()), 404, "not_found"),
            (AppError::Conflict(String::new()), 409, "conflict"),
            (AppError::Busy, 409, "busy"),
            (AppError::NotConnected, 409, "not_connected"),
            (AppError::Disabled(String::new()), 410, "disabled"),
            (AppError::Internal(String::new()), 500, "internal"),
            (AppError::GameLost { pid: 1 }, 500, "internal"),
            (AppError::OnlineCharacter, 403, "online_character"),
            (
                AppError::StaleSnapshot(String::new()),
                409,
                "stale_snapshot",
            ),
            (AppError::WriteFailed(String::new()), 500, "write_failed"),
            (AppError::FirstApplySingle(2), 400, "first_apply_single"),
            (
                AppError::FirstTransferSingle(3),
                400,
                "first_transfer_single",
            ),
            (AppError::NoUpdate(String::new()), 409, "no_update"),
            (
                AppError::SteamLoginRequired(String::new()),
                409,
                "steam_login_required",
            ),
            (AppError::StalePreview(String::new()), 409, "stale_preview"),
            (AppError::SteamFailed(String::new()), 502, "steam_failed"),
            (AppError::SteamRateLimited(60), 429, "steam_rate_limited"),
            (
                AppError::SteamNotReady(String::new()),
                409,
                "steam_not_ready",
            ),
        ];
        for (error, status, code) in cases {
            assert_eq!(error.status().as_u16(), status);
            assert_eq!(error.code(), code);
        }
    }

    #[test]
    fn rule_errors_go_to_top_level() {
        let error = AppError::RuleInvalid(vec![RuleError::new("rule.min_hits", "不可达")]);
        assert_eq!(
            Value::Object(error.extra()),
            json!({"errors": [{"path": "rule.min_hits", "message": "不可达"}]})
        );
    }

    #[test]
    fn store_errors_are_classified() {
        let refused = AppError::from(StoreError::WriteRefused {
            kind: DocumentKind::Rules,
        });
        assert_eq!(refused.code(), "conflict");
        let invalid = AppError::from(StoreError::InvalidDocument {
            kind: DocumentKind::Settings,
            reason: "x".to_owned(),
        });
        assert_eq!(invalid.code(), "invalid_request");
    }

    #[test]
    fn rate_limit_reports_retry_after() {
        let extra = Value::Object(AppError::SteamRateLimited(42).extra());
        assert_eq!(extra["retry_after"], 42);
    }
}
