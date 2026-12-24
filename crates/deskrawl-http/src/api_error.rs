use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::json;

/// `docs/api.md` 第 5 节错误码中 M1 会实际返回的部分；新增错误码必须保持该表的含义不变。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApiError {
    InvalidRequest,
    ForbiddenHost,
    ForbiddenOrigin,
    InvalidToken,
    NotFound,
    MethodNotAllowed,
    PayloadTooLarge,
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
        }
    }

    pub(crate) fn body_json(self) -> String {
        let error = json!({ "code": self.code(), "message": self.message() });
        let value = if self == Self::InvalidToken {
            json!({ "error": error, "session_expired": true })
        } else {
            json!({ "error": error })
        };
        value.to_string()
    }

    pub(crate) fn into_response(self) -> Response {
        json_response(self.status(), self.body_json())
    }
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

    const ALL: [ApiError; 7] = [
        ApiError::InvalidRequest,
        ApiError::ForbiddenHost,
        ApiError::ForbiddenOrigin,
        ApiError::InvalidToken,
        ApiError::NotFound,
        ApiError::MethodNotAllowed,
        ApiError::PayloadTooLarge,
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
    fn error_response_is_json_utf8() {
        let response = ApiError::NotFound.into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/json; charset=utf-8"
        );
    }
}
