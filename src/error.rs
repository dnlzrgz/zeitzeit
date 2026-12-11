use axum::{
    Json,
    extract::rejection::{JsonRejection, PathRejection, QueryRejection},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;

/// The only error type that turns into an HTTP response.
///
/// A problem that clients must tell apart from others with the same status
/// gets its own variant and `ErrorCode`.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// The resource in the URL doesn't exist or belongs to another user.
    #[error("{resource} not found")]
    NotFound { resource: &'static str },
    /// A project id in the request body doesn't exist for this user.
    #[error("project not found")]
    ProjectNotFound,
    /// A tag id in the request body doesn't exist for this user.
    #[error("tag not found")]
    TagNotFound,
    #[error("{0}")]
    BadRequest(String),
    #[error("invalid cursor")]
    InvalidCursor,
    #[error("{0}")]
    Validation(String),
    #[error("email is already registered")]
    EmailTaken,
    #[error("a project with this name already exists")]
    ProjectNameTaken,
    #[error("a tag with this name already exists")]
    TagNameTaken,
    #[error("project is archived")]
    ProjectArchived,
    #[error("a timer is already running")]
    TimerRunning,
    #[error("no timer is running")]
    NoTimerRunning,
    #[error("method not allowed")]
    MethodNotAllowed,
    #[error("authentication required")]
    Unauthorized,
    #[error("this action needs a session token")]
    SessionRequired,
    #[error("current password is incorrect")]
    WrongCurrentPassword,
    #[error("registration is closed")]
    RegistrationClosed,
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

/// Machine-readable error codes, sent as `code` in every problem details body.
///
/// Codes are part of the API contract. Clients match on them, so a code is
/// never renamed or given a new meaning. New codes can be added at any time,
/// so a client treats a code it doesn't know like any other error with the
/// same HTTP status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    InvalidCursor,
    Unauthorized,
    SessionRequired,
    WrongCurrentPassword,
    RegistrationClosed,
    NotFound,
    ProjectNotFound,
    TagNotFound,
    MethodNotAllowed,
    Conflict,
    EmailTaken,
    ProjectNameTaken,
    TagNameTaken,
    ProjectArchived,
    TimerRunning,
    NoTimerRunning,
    PayloadTooLarge,
    UnsupportedMediaType,
    ValidationFailed,
    RateLimited,
    InternalError,
    ServiceUnavailable,
}

impl ErrorCode {
    /// Returns the generic code for a status picked by an extractor rejection
    /// or a database error.
    fn for_status(status: StatusCode) -> Self {
        match status {
            StatusCode::NOT_FOUND => Self::NotFound,
            StatusCode::CONFLICT => Self::Conflict,
            StatusCode::PAYLOAD_TOO_LARGE => Self::PayloadTooLarge,
            StatusCode::UNSUPPORTED_MEDIA_TYPE => Self::UnsupportedMediaType,
            StatusCode::UNPROCESSABLE_ENTITY => Self::ValidationFailed,
            StatusCode::SERVICE_UNAVAILABLE => Self::ServiceUnavailable,
            status if status.is_server_error() => Self::InternalError,
            _ => Self::BadRequest,
        }
    }
}

/// RFC 9457 problem details.
///
/// `type` is always `about:blank`, because a self-hosted instance has no stable
/// URL to publish problem types at. `code` identifies the problem instead.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ProblemDetails {
    #[serde(rename = "type")]
    kind: &'static str,
    title: &'static str,
    status: u16,
    /// What went wrong, for programs. Match on this, never on `detail`.
    code: ErrorCode,
    /// What went wrong, for people. The wording can change.
    detail: String,
}

impl AppError {
    /// Like `From<sqlx::Error>`, but a unique violation of `constraint`
    /// becomes `conflict`, which should be a 409 variant.
    pub fn conflict_on(err: sqlx::Error, constraint: &str, conflict: AppError) -> AppError {
        match &err {
            sqlx::Error::Database(cause)
                if cause.is_unique_violation() && cause.constraint() == Some(constraint) =>
            {
                conflict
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

    fn status_code_and_detail(&self) -> (StatusCode, ErrorCode, String) {
        // For variants whose status and code never change. Their detail is
        // the `#[error]` text.
        let fixed = |status, code| (status, code, self.to_string());

        match self {
            AppError::NotFound { .. } => fixed(StatusCode::NOT_FOUND, ErrorCode::NotFound),
            AppError::ProjectNotFound => fixed(StatusCode::NOT_FOUND, ErrorCode::ProjectNotFound),
            AppError::TagNotFound => fixed(StatusCode::NOT_FOUND, ErrorCode::TagNotFound),
            AppError::BadRequest(_) => fixed(StatusCode::BAD_REQUEST, ErrorCode::BadRequest),
            AppError::InvalidCursor => fixed(StatusCode::BAD_REQUEST, ErrorCode::InvalidCursor),
            AppError::Validation(_) => fixed(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::ValidationFailed,
            ),
            AppError::EmailTaken => fixed(StatusCode::CONFLICT, ErrorCode::EmailTaken),
            AppError::ProjectNameTaken => fixed(StatusCode::CONFLICT, ErrorCode::ProjectNameTaken),
            AppError::TagNameTaken => fixed(StatusCode::CONFLICT, ErrorCode::TagNameTaken),
            AppError::ProjectArchived => fixed(StatusCode::CONFLICT, ErrorCode::ProjectArchived),
            AppError::TimerRunning => fixed(StatusCode::CONFLICT, ErrorCode::TimerRunning),
            AppError::NoTimerRunning => fixed(StatusCode::CONFLICT, ErrorCode::NoTimerRunning),
            AppError::MethodNotAllowed => {
                fixed(StatusCode::METHOD_NOT_ALLOWED, ErrorCode::MethodNotAllowed)
            }
            AppError::Unauthorized => fixed(StatusCode::UNAUTHORIZED, ErrorCode::Unauthorized),
            AppError::SessionRequired => fixed(StatusCode::FORBIDDEN, ErrorCode::SessionRequired),
            AppError::WrongCurrentPassword => {
                fixed(StatusCode::FORBIDDEN, ErrorCode::WrongCurrentPassword)
            }
            AppError::RegistrationClosed => {
                fixed(StatusCode::FORBIDDEN, ErrorCode::RegistrationClosed)
            }
            AppError::TooManyRequests => {
                fixed(StatusCode::TOO_MANY_REQUESTS, ErrorCode::RateLimited)
            }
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

                (status, ErrorCode::for_status(status), detail)
            }
            AppError::Path(rejection) => {
                let status = rejection.status();
                let detail = if status.is_server_error() {
                    // Wrong number of params or an unsupported type.
                    "internal server error".to_owned()
                } else {
                    rejection.body_text()
                };

                (status, ErrorCode::for_status(status), detail)
            }
            AppError::Query(rejection) => {
                let status = rejection.status();
                (status, ErrorCode::for_status(status), rejection.body_text())
            }
            AppError::Database(err) => {
                let (status, detail) = db_status_and_detail(err);
                (status, ErrorCode::for_status(status), detail)
            }
            AppError::Internal(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::InternalError,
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
        let (status, code, detail) = self.status_code_and_detail();

        if status.is_server_error() {
            tracing::error!(error = ?self, "request failed");
        }

        let body = ProblemDetails {
            kind: "about:blank",
            title: status.canonical_reason().unwrap_or("Error"),
            status: status.as_u16(),
            code,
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
