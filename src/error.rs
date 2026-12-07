use axum::{
    Json,
    extract::rejection::{JsonRejection, PathRejection, QueryRejection},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;

/// The only error type that turns into an HTTP response.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{resource} not found")]
    NotFound { resource: &'static str },
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Conflict(String),
    #[error("method not allowed")]
    MethodNotAllowed,
    #[error("authentication required")]
    Unauthorized,
    #[error("{0}")]
    Forbidden(String),
    #[error("too many requests")]
    TooManyRequests,
    #[error(transparent)]
    Json(#[from] JsonRejection),
    #[error(transparent)]
    Path(#[from] PathRejection),
    #[error(transparent)]
    Query(#[from] QueryRejection),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// RFC 9457 problem details.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ProblemDetails {
    #[serde(rename = "type")]
    kind: &'static str,
    title: &'static str,
    status: u16,
    detail: String,
}

impl AppError {
    /// Like `From<sqlx::Error>`, but a unique violation of `constraint`
    /// becomes a 409 with `detail`.
    pub fn conflict_on(err: sqlx::Error, constraint: &str, detail: &str) -> AppError {
        match &err {
            sqlx::Error::Database(cause)
                if cause.is_unique_violation() && cause.constraint() == Some(constraint) =>
            {
                AppError::Conflict(detail.to_owned())
            }
            _ => err.into(),
        }
    }

    /// Like `conflict_on`, for a CHECK `constraint` and a 422. Only for rules
    /// that compare a new value with a stored one, which can't be checked
    /// before the write.
    pub fn invalid_on(err: sqlx::Error, constraint: &str, detail: &str) -> AppError {
        match &err {
            sqlx::Error::Database(cause)
                if cause.is_check_violation() && cause.constraint() == Some(constraint) =>
            {
                AppError::Validation(detail.to_owned())
            }
            _ => err.into(),
        }
    }

    fn status_and_detail(&self) -> (StatusCode, String) {
        match self {
            AppError::NotFound { .. } => (StatusCode::NOT_FOUND, self.to_string()),
            AppError::BadRequest(_) => (StatusCode::BAD_REQUEST, self.to_string()),
            AppError::Validation(_) => (StatusCode::UNPROCESSABLE_ENTITY, self.to_string()),
            AppError::Conflict(_) => (StatusCode::CONFLICT, self.to_string()),
            AppError::MethodNotAllowed => (StatusCode::METHOD_NOT_ALLOWED, self.to_string()),
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, self.to_string()),
            AppError::Forbidden(_) => (StatusCode::FORBIDDEN, self.to_string()),
            AppError::TooManyRequests => (StatusCode::TOO_MANY_REQUESTS, self.to_string()),
            AppError::Json(rejection) => {
                let status = rejection.status();
                let detail = match status {
                    StatusCode::UNPROCESSABLE_ENTITY => rejection.body_text(),
                    StatusCode::BAD_REQUEST => "malformed JSON".to_owned(),
                    StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                        "expected Content-Type: application/json".to_owned()
                    }
                    StatusCode::PAYLOAD_TOO_LARGE => "request body too large".to_owned(),
                    _ => "invalid request body".to_owned(),
                };

                (status, detail)
            }
            AppError::Path(rejection) => match rejection.status() {
                // Wrong number of params or an unsupported type.
                status if status.is_server_error() => (status, "internal server error".to_owned()),
                status => (status, rejection.body_text()),
            },
            AppError::Query(rejection) => (rejection.status(), rejection.body_text()),
            AppError::Database(err) => db_status_and_detail(err),
            AppError::Internal(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal server error".to_owned(),
            ),
        }
    }
}

fn db_status_and_detail(err: &sqlx::Error) -> (StatusCode, String) {
    let (status, detail) = match err {
        sqlx::Error::RowNotFound => (StatusCode::INTERNAL_SERVER_ERROR, "internal server error"),
        sqlx::Error::PoolTimedOut => (
            StatusCode::SERVICE_UNAVAILABLE,
            "service temporarily unavailable",
        ),
        // lock_timeout, statement_timeout and deadlock. Retrying can succeed.
        sqlx::Error::Database(cause)
            if matches!(cause.code().as_deref(), Some("55P03" | "57014" | "40P01")) =>
        {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "service temporarily unavailable",
            )
        }
        sqlx::Error::Database(cause) if cause.is_unique_violation() => {
            (StatusCode::CONFLICT, "resource already exists")
        }
        // 404, so the client can't tell whether another user's id exists.
        sqlx::Error::Database(cause) if cause.is_foreign_key_violation() => {
            (StatusCode::NOT_FOUND, "resource not found")
        }
        sqlx::Error::Database(cause) if cause.is_check_violation() => {
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid input")
        }
        // 22021: Postgres cannot store NUL in text.
        sqlx::Error::Database(cause) if cause.code().as_deref() == Some("22021") => {
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid input")
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "internal server error"),
    };

    (status, detail.to_owned())
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, detail) = self.status_and_detail();

        if status.is_server_error() {
            tracing::error!(error = ?self, "request failed");
        }

        let body = ProblemDetails {
            kind: "about:blank",
            title: status.canonical_reason().unwrap_or("Error"),
            status: status.as_u16(),
            detail,
        };

        let mut response = Json(body).into_response();
        *response.status_mut() = status;
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );

        if status == StatusCode::SERVICE_UNAVAILABLE {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
        }

        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }

        response
    }
}
