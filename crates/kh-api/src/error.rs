//! API errors. The JSON body carries a stable `error` code for the client
//! and a human message. Internal details are logged, never returned.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use kh_policy::token::TokenDenied;
use kh_secrets::SecretError;
use kh_store::StoreError;
use serde::Serialize;
use thiserror::Error;
use utoipa::ToSchema;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("sign in first")]
    Unauthenticated,
    #[error("confirm it is you with a passkey or authenticator code first")]
    StepUpRequired,
    #[error("wrong username, password or code")]
    InvalidCredentials,
    #[error("too many attempts; try again in {0} seconds")]
    Locked(i64),
    #[error("this API token is unknown, was revoked or has expired")]
    BadToken,
    #[error("{0}")]
    Token(#[from] TokenDenied),
    #[error("too many requests with this token; try again in {0} seconds")]
    TooManyRequests(i64),
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    BadRequest(String),
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Upstream(String),
    #[error("too many requests at once; try again shortly")]
    Busy,
    #[error("internal error")]
    Internal(String),
}

/// Error body for every non-2xx answer.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    /// Stable machine-readable code, e.g. `step_up_required`.
    pub error: &'static str,
    pub message: String,
}

impl ApiError {
    fn parts(&self) -> (StatusCode, &'static str) {
        match self {
            ApiError::Unauthenticated => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            ApiError::StepUpRequired => (StatusCode::FORBIDDEN, "step_up_required"),
            ApiError::InvalidCredentials => (StatusCode::UNAUTHORIZED, "invalid_credentials"),
            ApiError::Locked(_) => (StatusCode::TOO_MANY_REQUESTS, "locked"),
            ApiError::BadToken => (StatusCode::UNAUTHORIZED, "bad_token"),
            ApiError::Token(denied) => {
                let code = match denied {
                    TokenDenied::MissingRight(_) => "missing_right",
                    TokenDenied::OtherApp => "other_app",
                    TokenDenied::NeedsAllApps => "needs_all_apps",
                    TokenDenied::NotForTokens => "not_for_tokens",
                };
                (StatusCode::FORBIDDEN, code)
            }
            ApiError::TooManyRequests(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            ApiError::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            ApiError::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            ApiError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            ApiError::Upstream(_) => (StatusCode::BAD_GATEWAY, "upstream"),
            ApiError::Busy => (StatusCode::SERVICE_UNAVAILABLE, "busy"),
            ApiError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        }
    }

    pub(crate) fn bad(msg: impl Into<String>) -> Self {
        ApiError::BadRequest(msg.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let ApiError::Internal(detail) = &self {
            tracing::error!(%detail, "request failed");
        }
        let (status, error) = self.parts();
        let body = ErrorBody {
            error,
            message: self.to_string(),
        };
        let mut resp = (status, Json(body)).into_response();
        if let ApiError::TooManyRequests(secs) | ApiError::Locked(secs) = self {
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        resp
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::AlreadyExists(what) => ApiError::Conflict(format!("{what} already exists")),
            StoreError::NotFound(_) => ApiError::NotFound,
            StoreError::NoFreePort => ApiError::Conflict("no free app port left".into()),
            other => ApiError::Internal(other.to_string()),
        }
    }
}

impl From<SecretError> for ApiError {
    fn from(e: SecretError) -> Self {
        ApiError::Internal(e.to_string())
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
