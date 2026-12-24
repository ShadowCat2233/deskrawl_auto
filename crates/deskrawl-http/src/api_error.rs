use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Map, Value, json};

/// `docs/api.md` 第 5 节错误码中本 crate 自己会返回的部分；新增错误码必须保持该表的含义不变。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApiError {
    InvalidRequest,
    ForbiddenHost,
    ForbiddenOrigin,
    InvalidToken,
    NotFound,
    MethodNotAllowed,
    PayloadTooLarge,
    Internal,
}

impl ApiError {
    pub(crate) fn status(self) -> StatusCode {
        match self {
            Self::InvalidRequest => StatusCode::BAD_REQUEST,
            Self::ForbiddenHost | Self::ForbiddenOrigin | Self::InvalidToken => {
                StatusCode::FORBIDDEN
            }
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            Self::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::ForbiddenHost => "forbidden_host",
            Self::ForbiddenOrigin => "forbidden_origin",
            Self::InvalidToken => "invalid_token",
            Self::NotFound => "not_found",
            Self::MethodNotAllowed => "method_not_allowed",
            Self::PayloadTooLarge => "payload_too_large",
            Self::Internal => "internal",
        }
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::InvalidRequest => "请求格式无效。",
            Self::ForbiddenHost => "仅限本机访问。",
            Self::ForbiddenOrigin => "操作来源无效，请重新打开助手页面。",
            Self::InvalidToken => "会话已失效，请重新打开助手页面。",
            Self::NotFound => "资源不存在。",
            Self::MethodNotAllowed => "不支持的请求方法。",
            Self::PayloadTooLarge => "请求过大。",
            Self::Internal => "内部错误。",
        }
    }

    pub(crate) fn body_json(self) -> String {
        let mut extra = Map::new();
        if self == Self::InvalidToken {
            extra.insert("session_expired".to_owned(), Value::Bool(true));
        }
        error_body(self.code(), self.message(), extra).to_string()
    }

    pub(crate) fn into_response(self) -> Response {
        json_response(self.status(), self.body_json())
    }

    /// 挂载路由返回的非 JSON 错误（axum 的路由回退与提取器拒绝）对应的统一错误。
    pub(crate) fn for_status(status: StatusCode) -> Option<Self> {
        match status {
            StatusCode::NOT_FOUND => Some(Self::NotFound),
            StatusCode::METHOD_NOT_ALLOWED => Some(Self::MethodNotAllowed),
            StatusCode::PAYLOAD_TOO_LARGE => Some(Self::PayloadTooLarge),
            s if s.is_client_error() => Some(Self::InvalidRequest),
            s if s.is_server_error() => Some(Self::Internal),
            _ => None,
        }
    }
}

fn error_body(code: &str, message: &str, extra: Map<String, Value>) -> Value {
    let mut body = Map::new();
    body.insert(
        "error".to_owned(),
        json!({ "code": code, "message": message }),
    );
    for (key, value) in extra {
        if key != "error" {
            body.insert(key, value);
        }
    }
    Value::Object(body)
}

/// 按 `docs/api.md` 第 5 节的格式构造错误响应：`{"error": {"code", "message"}, ...extra}`。
///
/// `extra` 中的字段与 `error` 并列放在顶层（例如规则校验错误列表）；名为 `error` 的键被忽略。
/// 通用安全响应头由服务统一添加。
pub fn error_response(
    status: StatusCode,
    code: &str,
    message: &str,
    extra: Map<String, Value>,
) -> Response {
    json_response(status, error_body(code, message, extra).to_string())
}

/// 以 `application/json; charset=utf-8` 返回 JSON 值。
pub fn json_value_response(status: StatusCode, value: &Value) -> Response {
    json_response(status, value.to_string())
}

pub(crate) fn json_response(status: StatusCode, body: String) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const ALL: [ApiError; 8] = [
        ApiError::InvalidRequest,
        ApiError::ForbiddenHost,
        ApiError::ForbiddenOrigin,
        ApiError::InvalidToken,
        ApiError::NotFound,
        ApiError::MethodNotAllowed,
        ApiError::PayloadTooLarge,
        ApiError::Internal,
    ];

    #[test]
    fn table_matches_contract() {
        let expected = [
            (400, "invalid_request", "请求格式无效。"),
            (403, "forbidden_host", "仅限本机访问。"),
            (
                403,
                "forbidden_origin",
                "操作来源无效，请重新打开助手页面。",
            ),
            (403, "invalid_token", "会话已失效，请重新打开助手页面。"),
            (404, "not_found", "资源不存在。"),
            (405, "method_not_allowed", "不支持的请求方法。"),
            (413, "payload_too_large", "请求过大。"),
            (500, "internal", "内部错误。"),
        ];
        for (err, (status, code, message)) in ALL.iter().zip(expected) {
            assert_eq!(err.status().as_u16(), status);
            assert_eq!(err.code(), code);
            assert_eq!(err.message(), message);
        }
    }

    #[test]
    fn session_expired_only_for_invalid_token() {
        for err in ALL {
            let value: Value = serde_json::from_str(&err.body_json()).unwrap();
            assert_eq!(value["error"]["code"], err.code());
            assert_eq!(value["error"]["message"], err.message());
            let object = value.as_object().unwrap();
            if err == ApiError::InvalidToken {
                assert_eq!(value["session_expired"], Value::Bool(true));
                assert_eq!(object.len(), 2);
            } else {
                assert!(!object.contains_key("session_expired"));
                assert_eq!(object.len(), 1);
            }
        }
    }

    #[test]
    fn extra_fields_sit_beside_error_and_cannot_replace_it() {
        let mut extra = Map::new();
        extra.insert("errors".to_owned(), json!([{"path": "a", "message": "b"}]));
        extra.insert("error".to_owned(), json!("覆盖"));
        let body = error_body("rule_invalid", "规则校验失败。", extra);
        assert_eq!(
            body,
            json!({
                "error": {"code": "rule_invalid", "message": "规则校验失败。"},
                "errors": [{"path": "a", "message": "b"}],
            })
        );
    }

    #[test]
    fn statuses_map_to_uniform_errors() {
        assert_eq!(
            ApiError::for_status(StatusCode::NOT_FOUND),
            Some(ApiError::NotFound)
        );
        assert_eq!(
            ApiError::for_status(StatusCode::UNPROCESSABLE_ENTITY),
            Some(ApiError::InvalidRequest)
        );
        assert_eq!(
            ApiError::for_status(StatusCode::BAD_GATEWAY),
            Some(ApiError::Internal)
        );
        assert_eq!(ApiError::for_status(StatusCode::OK), None);
    }

    #[test]
    fn error_response_is_json_utf8() {
        let response = ApiError::NotFound.into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/json; charset=utf-8"
        );
    }
}
