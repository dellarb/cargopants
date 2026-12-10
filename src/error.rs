//! The one error shape (D22): `{"error": {"code", "message", "details", "state"}}`.

use axum::{
    Json,
    http::{HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub details: Option<Box<Value>>,
    pub state: Option<Box<Value>>,
    pub headers: Vec<(&'static str, String)>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> ApiError {
        ApiError {
            status,
            code,
            message: message.into(),
            details: None,
            state: None,
            headers: Vec::new(),
        }
    }
    pub fn details(mut self, d: Value) -> ApiError {
        self.details = Some(Box::new(d));
        self
    }
    pub fn state(mut self, s: Value) -> ApiError {
        self.state = Some(Box::new(s));
        self
    }
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> ApiError {
        self.headers.push((name, value.into()));
        self
    }

    pub fn bad_request(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }
    pub fn validation(message: impl Into<String>) -> ApiError {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
            message,
        )
    }
    pub fn unauthorized(code: &'static str, message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::UNAUTHORIZED, code, message).header("www-authenticate", "Bearer")
    }
    pub fn forbidden_scope() -> ApiError {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden_scope",
            "this key's scope does not allow this operation",
        )
    }
    pub fn app_not_found() -> ApiError {
        ApiError::new(StatusCode::NOT_FOUND, "app_not_found", "no such app")
    }
    pub fn internal(what: &str, e: impl std::fmt::Display) -> ApiError {
        // Log the cause; never put it in the response (it could hold paths or SQL).
        eprintln!("internal error: {what}: {e}");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
    }
    pub fn busy(state: Option<Value>) -> ApiError {
        let e = ApiError::new(
            StatusCode::CONFLICT,
            "operation_in_progress",
            "another operation on this app is running; wait and re-read its state",
        );
        match state {
            Some(s) => e.state(s),
            None => e,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut error = json!({"code": self.code, "message": self.message});
        if let Some(d) = self.details {
            error["details"] = *d;
        }
        if let Some(s) = self.state {
            error["state"] = *s;
        }
        let mut resp = (self.status, Json(json!({ "error": error }))).into_response();
        for (n, v) in self.headers {
            if let Ok(v) = HeaderValue::from_str(&v) {
                resp.headers_mut().insert(HeaderName::from_static(n), v);
            }
        }
        resp
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        ApiError::internal("database", e)
    }
}
