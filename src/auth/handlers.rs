use std::str::FromStr;

use axum::{Json, extract::State, http::StatusCode};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use garde::Validate;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    auth::{
        repo,
        tokens::{self, TokenKind},
    },
    error::{AppError, ProblemDetails},
    extract::AppJson,
    state::AppState,
    users::{self, DisplayName, UserResponse, normalize_email},
};

use super::extractor::AuthUser;

const MAX_PASSWORD_CHARS: usize = 128;

#[derive(Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterRequest {
    #[garde(email, length(max = 254))]
    #[schema(format = Email, max_length = 254, example = "ada@example.com")]
    email: String,
    #[garde(skip)]
    #[schema(value_type = String, min_length = 1, max_length = 254, pattern = r"^[^\x00-\x1F\x7F-\x9F]*$", example = "Ada")]
    display_name: DisplayName,
    #[garde(length(chars, min = 10, max = 128))]
    #[schema(format = Password, min_length = 10, max_length = 128)]
    password: String,
    /// IANA timezone name, like `Europe/Madrid`. Date filters use it.
    #[serde(default = "default_timezone")]
    #[garde(custom(valid_timezone))]
    #[schema(default = "UTC", example = "Europe/Madrid")]
    timezone: String,
}

fn default_timezone() -> String {
    "UTC".to_owned()
}

fn valid_timezone(value: &str, _: &()) -> garde::Result {
    Tz::from_str(value)
        .map(|_| ())
        .map_err(|_| garde::Error::new("unknown IANA timezone"))
}

impl RegisterRequest {
    fn normalize(&mut self) {
        self.email = normalize_email(&self.email);
    }
}

#[utoipa::path(
    post,
    path = "/register",
    tag = "auth",
    request_body = RegisterRequest,
    responses(
        (status = CREATED, description = "User created", body = UserResponse),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "Email already registered",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Missing, unknown or invalid fields",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded",
            body = ProblemDetails, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait before retrying"))),
    ),
)]
pub async fn register(
    State(state): State<AppState>,
    AppJson(mut req): AppJson<RegisterRequest>,
) -> Result<(StatusCode, Json<UserResponse>), AppError> {
    req.normalize();
    req.validate()
        .map_err(|report| AppError::Validation(report.to_string()))?;

    let password_hash = state.hasher.hash(req.password).await?;

    let user = users::repo::insert(
        &state.pool,
        &users::repo::NewUser {
            email: &req.email,
            display_name: req.display_name.as_str(),
            password_hash: &password_hash,
            timezone: &req.timezone,
        },
    )
    .await?;

    Ok((StatusCode::CREATED, Json(user.into())))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    #[schema(example = "ada@example.com")]
    email: String,
    #[schema(format = Password)]
    password: String,
}

#[derive(Serialize, ToSchema)]
pub struct LoginResponse {
    /// Session token for `Authorization: Bearer <token>`. Returned only once.
    token: String,
    expires_at: DateTime<Utc>,
}

#[utoipa::path(
    post,
    path = "/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = OK, description = "Session created", body = LoginResponse),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Wrong email or password (not distinguished)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Missing or unknown fields, or characters that cannot be stored (NUL)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded",
            body = ProblemDetails, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait before retrying"))),
    ),
)]
pub async fn login(
    State(state): State<AppState>,
    AppJson(req): AppJson<LoginRequest>,
) -> Result<Json<LoginResponse>, AppError> {
    if req.password.chars().count() > MAX_PASSWORD_CHARS {
        return Err(AppError::Unauthorized);
    }

    let email = normalize_email(&req.email);
    let user = users::repo::find_by_email(&state.pool, &email).await?;

    let stored = user.as_ref().map(|u| u.password_hash.clone());
    let password_ok = state.hasher.verify(req.password, stored).await?;

    // Unknown email and wrong password get the same response.
    let user = user.filter(|_| password_ok).ok_or(AppError::Unauthorized)?;

    let expires_at = Utc::now()
        .checked_add_signed(state.config.session_ttl)
        .ok_or_else(|| anyhow::anyhow!("session expiry out of range"))?;

    let token = tokens::generate()?;
    let stored = repo::insert_token(
        &state.pool,
        user.id,
        &user.password_hash,
        TokenKind::Session,
        "session",
        &token.hash[..],
        Some(expires_at),
    )
    .await?;

    // The password changed while it was being verified.
    if !stored {
        return Err(AppError::Unauthorized);
    }

    Ok(Json(LoginResponse {
        token: token.plaintext,
        expires_at,
    }))
}

#[utoipa::path(
    post,
    path = "/logout",
    tag = "auth",
    security(("bearer" = [])),
    responses(
        (status = NO_CONTENT, description = "The token used for this request is revoked"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn logout(State(state): State<AppState>, auth: AuthUser) -> Result<StatusCode, AppError> {
    repo::revoke_token(&state.pool, auth.token_id, auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangePasswordRequest {
    #[garde(skip)]
    #[schema(format = Password)]
    current_password: String,
    #[garde(length(chars, min = 10, max = 128))]
    #[schema(format = Password, min_length = 10, max_length = 128)]
    new_password: String,
}

#[utoipa::path(
    post,
    path = "/password",
    tag = "auth",
    security(("bearer" = [])),
    request_body = ChangePasswordRequest,
    responses(
        (status = NO_CONTENT, description = "Password changed. Every other token of the user is revoked and the token used for this request stays valid. A new password equal to the current one is accepted and revokes the other tokens too"),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = FORBIDDEN, description = "Wrong current password",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Missing or unknown fields, or a new password that is too short or too long",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded",
            body = ProblemDetails, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait before retrying"))),
    ),
)]
pub async fn change_password(
    State(state): State<AppState>,
    auth: AuthUser,
    AppJson(req): AppJson<ChangePasswordRequest>,
) -> Result<StatusCode, AppError> {
    req.validate()
        .map_err(|report| AppError::Validation(report.to_string()))?;

    if req.current_password.chars().count() > MAX_PASSWORD_CHARS {
        return Err(wrong_current_password());
    }

    let user = users::repo::find_by_id(&state.pool, auth.user_id)
        .await?
        .ok_or(AppError::Unauthorized)?;

    if !state
        .hasher
        .verify(req.current_password, Some(user.password_hash.clone()))
        .await?
    {
        return Err(wrong_current_password());
    }

    let new_hash = state.hasher.hash(req.new_password).await?;

    // False when a concurrent change replaced the hash that was just verified.
    if !repo::change_password(
        &state.pool,
        auth.user_id,
        &user.password_hash,
        &new_hash,
        auth.token_id,
    )
    .await?
    {
        return Err(wrong_current_password());
    }

    Ok(StatusCode::NO_CONTENT)
}

fn wrong_current_password() -> AppError {
    AppError::Forbidden("current password is incorrect".to_owned())
}
