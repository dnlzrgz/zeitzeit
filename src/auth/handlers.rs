use std::str::FromStr;

use axum::{Json, extract::State, http::StatusCode};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use garde::Validate;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    auth::{
        ApiToken, TokenName, repo,
        tokens::{self, TokenKind},
    },
    error::{AppError, ProblemDetails},
    extract::{AppJson, AppPath, AppQuery},
    pagination::{Page, PageParams},
    state::AppState,
    users::{self, DisplayName, UserResponse, normalize_email},
};

use super::extractor::{AuthUser, RegistrationOpen, SessionUser};

const MAX_PASSWORD_CHARS: usize = 128;

/// The unique constraint on `users.email`.
const EMAIL_UNIQUE: &str = "users_email_key";

fn email_conflict(err: sqlx::Error) -> AppError {
    AppError::conflict_on(err, EMAIL_UNIQUE, AppError::EmailTaken)
}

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
    operation_id = "register",
    tag = "auth",
    request_body = RegisterRequest,
    responses(
        (status = CREATED, description = "User created", body = UserResponse),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = FORBIDDEN, description = "Registration is closed on this instance (`registration_closed`)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "Email already registered (`email_taken`)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Missing, unknown or invalid fields",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded",
            body = ProblemDetails, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait before retrying"))),
    ),
)]
pub async fn register(
    _: RegistrationOpen,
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
    .await
    .map_err(email_conflict)?;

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
    operation_id = "login",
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
    operation_id = "logout",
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
    operation_id = "change_password",
    tag = "auth",
    security(("bearer" = [])),
    request_body = ChangePasswordRequest,
    responses(
        (status = NO_CONTENT, description = "Password changed. Every other token of the user is revoked and the token used for this request stays valid. A new password equal to the current one is accepted and revokes the other tokens too"),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = FORBIDDEN, description = "Wrong current password (`wrong_current_password`), or an API token was used (`session_required`). Only a session token can change the password",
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
    auth: SessionUser,
    AppJson(req): AppJson<ChangePasswordRequest>,
) -> Result<StatusCode, AppError> {
    req.validate()
        .map_err(|report| AppError::Validation(report.to_string()))?;

    if req.current_password.chars().count() > MAX_PASSWORD_CHARS {
        return Err(AppError::WrongCurrentPassword);
    }

    let user = users::repo::find_by_id(&state.pool, auth.user_id)
        .await?
        .ok_or(AppError::Unauthorized)?;

    if !state
        .hasher
        .verify(req.current_password, Some(user.password_hash.clone()))
        .await?
    {
        return Err(AppError::WrongCurrentPassword);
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
        return Err(AppError::WrongCurrentPassword);
    }

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeEmailRequest {
    #[garde(skip)]
    #[schema(format = Password)]
    current_password: String,
    #[garde(email, length(max = 254))]
    #[schema(format = Email, max_length = 254, example = "ada@example.org")]
    new_email: String,
}

#[utoipa::path(
    post,
    path = "/email",
    operation_id = "change_email",
    tag = "auth",
    security(("bearer" = [])),
    request_body = ChangeEmailRequest,
    responses(
        (status = OK, description = "Email changed, and the user's other tokens stay valid. The current email is accepted and changes nothing", body = UserResponse),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = FORBIDDEN, description = "Wrong current password (`wrong_current_password`), or an API token was used (`session_required`). Only a session token can change the email",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "Email already registered by another user (`email_taken`)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Missing, unknown or invalid fields",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded. Shared with password changes",
            body = ProblemDetails, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait before retrying"))),
    ),
)]
pub async fn change_email(
    State(state): State<AppState>,
    auth: SessionUser,
    AppJson(mut req): AppJson<ChangeEmailRequest>,
) -> Result<Json<UserResponse>, AppError> {
    req.new_email = normalize_email(&req.new_email);
    req.validate()
        .map_err(|report| AppError::Validation(report.to_string()))?;

    if req.current_password.chars().count() > MAX_PASSWORD_CHARS {
        return Err(AppError::WrongCurrentPassword);
    }

    let user = users::repo::find_by_id(&state.pool, auth.user_id)
        .await?
        .ok_or(AppError::Unauthorized)?;

    if !state
        .hasher
        .verify(req.current_password, Some(user.password_hash.clone()))
        .await?
    {
        return Err(AppError::WrongCurrentPassword);
    }

    let user = repo::change_email(
        &state.pool,
        auth.user_id,
        &user.password_hash,
        &req.new_email,
    )
    .await
    .map_err(email_conflict)?
    // A concurrent change replaced the hash that was just verified.
    .ok_or(AppError::WrongCurrentPassword)?;

    Ok(Json(user.into()))
}

fn default_expires_in_days() -> i32 {
    365
}

#[derive(Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateApiTokenRequest {
    #[garde(skip)]
    #[schema(value_type = String, min_length = 1, max_length = 100, pattern = r"^[^\x00-\x1F\x7F-\x9F]*$", example = "laptop cli")]
    name: TokenName,
    /// Days until the token expires.
    #[serde(default = "default_expires_in_days")]
    #[garde(range(min = 1, max = 365))]
    #[schema(minimum = 1, maximum = 365, default = 365)]
    expires_in_days: i32,
}

#[derive(Serialize, ToSchema)]
pub struct ApiTokenResponse {
    id: Uuid,
    name: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

impl From<ApiToken> for ApiTokenResponse {
    fn from(t: ApiToken) -> Self {
        Self {
            id: t.id,
            name: t.name,
            created_at: t.created_at,
            expires_at: t.expires_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct NewApiTokenResponse {
    id: Uuid,
    name: String,
    /// API token for `Authorization: Bearer <token>`. Returned only once.
    token: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

#[utoipa::path(
    post,
    path = "/tokens",
    operation_id = "create_api_token",
    tag = "auth",
    security(("bearer" = [])),
    request_body = CreateApiTokenRequest,
    responses(
        (status = CREATED, description = "API token created", body = NewApiTokenResponse),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = FORBIDDEN, description = "An API token was used (`session_required`). Only a session token can create tokens",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Missing, unknown or invalid fields",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn create_token(
    State(state): State<AppState>,
    auth: SessionUser,
    AppJson(req): AppJson<CreateApiTokenRequest>,
) -> Result<(StatusCode, Json<NewApiTokenResponse>), AppError> {
    req.validate()
        .map_err(|report| AppError::Validation(report.to_string()))?;

    let token = tokens::generate()?;
    let stored = repo::insert_api_token(
        &state.pool,
        auth.user_id,
        auth.token_id,
        req.name.as_str(),
        &token.hash[..],
        req.expires_in_days,
    )
    .await?
    // The session was revoked or expired after it was checked.
    .ok_or(AppError::Unauthorized)?;

    Ok((
        StatusCode::CREATED,
        Json(NewApiTokenResponse {
            id: stored.id,
            name: stored.name,
            token: token.plaintext,
            created_at: stored.created_at,
            expires_at: stored.expires_at,
        }),
    ))
}

#[utoipa::path(
    get,
    path = "/tokens",
    operation_id = "list_api_tokens",
    tag = "auth",
    security(("bearer" = [])),
    params(PageParams),
    responses(
        (status = OK, description = "Active API tokens, newest first. Session tokens are not listed", body = Page<ApiTokenResponse>),
        (status = BAD_REQUEST, description = "Invalid query parameter or cursor",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = FORBIDDEN, description = "An API token was used (`session_required`). Only a session token can list tokens",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn list_tokens(
    State(state): State<AppState>,
    auth: SessionUser,
    AppQuery(page): AppQuery<PageParams>,
) -> Result<Json<Page<ApiTokenResponse>>, AppError> {
    let limit = page.limit();
    let after = page.after::<Uuid>()?;

    let rows =
        repo::list_api_tokens(&state.pool, auth.user_id, after, i64::from(limit) + 1).await?;

    Ok(Json(Page::from_rows(rows, limit, |t| t.id)))
}

#[utoipa::path(
    delete,
    path = "/tokens/{id}",
    operation_id = "revoke_api_token",
    tag = "auth",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "API token id")),
    responses(
        (status = NO_CONTENT, description = "API token revoked"),
        (status = BAD_REQUEST, description = "The id is not a valid UUID",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = FORBIDDEN, description = "An API token was used (`session_required`). Only a session token can revoke tokens",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No active API token with this id for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn revoke_token(
    State(state): State<AppState>,
    auth: SessionUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    if !repo::revoke_api_token(&state.pool, id, auth.user_id).await? {
        return Err(AppError::NotFound { resource: "token" });
    }

    Ok(StatusCode::NO_CONTENT)
}
