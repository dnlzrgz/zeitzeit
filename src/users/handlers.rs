use axum::{Json, extract::State};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{
    auth::extractor::AuthUser,
    error::{AppError, ProblemDetails},
    extract::{AppJson, present},
    state::AppState,
    users::{DisplayName, UserResponse, WeekStart, repo, validate_timezone},
};

#[utoipa::path(
    get,
    path = "/me",
    operation_id = "get_me",
    tag = "users",
    security(("bearer" = [])),
    responses(
        (status = OK, description = "The authenticated user", body = UserResponse),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn me(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<UserResponse>, AppError> {
    let user = repo::find_by_id(&state.pool, auth.user_id)
        .await?
        .ok_or(AppError::Unauthorized)?; // user deleted after token is checked
    Ok(Json(user.into()))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateUserRequest {
    /// Surrounding whitespace is removed first. The limits apply to the trimmed value.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = String, min_length = 1, max_length = 254, pattern = r"^[^\x00-\x1F\x7F-\x9F]*$", example = "Ada")]
    display_name: Option<DisplayName>,
    /// IANA timezone name with exact case, like `Europe/Madrid`.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = String, example = "Europe/Madrid")]
    timezone: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = WeekStart)]
    week_start: Option<WeekStart>,
}

#[utoipa::path(
      patch,
      path = "/me",
      operation_id = "update_me",
      tag = "users",
      security(("bearer" = [])),
      request_body = UpdateUserRequest,
      responses(
          (status = OK, description = "User updated. Omitted fields are unchanged", body = UserResponse),
          (status = BAD_REQUEST, description = "Malformed JSON",
              body = ProblemDetails, content_type = "application/problem+json"),
          (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
              body = ProblemDetails, content_type = "application/problem+json"),
          (status = UNPROCESSABLE_ENTITY, description = "Unknown, null or invalid fields",
              body = ProblemDetails, content_type = "application/problem+json"),
      ),
  )]
pub async fn update_me(
    State(state): State<AppState>,
    auth: AuthUser,
    AppJson(req): AppJson<UpdateUserRequest>,
) -> Result<Json<UserResponse>, AppError> {
    if let Some(tz) = &req.timezone {
        validate_timezone(&state.pool, tz).await?;
    }

    let user = repo::update(
        &state.pool,
        auth.user_id,
        req.display_name.as_ref().map(DisplayName::as_str),
        req.timezone.as_deref(),
        req.week_start,
    )
    .await?
    .ok_or(AppError::Unauthorized)?;

    Ok(Json(user.into()))
}
