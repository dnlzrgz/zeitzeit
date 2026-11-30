use axum::{Json, extract::State};

use crate::{
    auth::extractor::AuthUser,
    error::AppError,
    state::AppState,
    users::{UserResponse, repo},
};

#[utoipa::path(
    get,
    path = "/me",
    tag = "users",
    security(("bearer" = [])),
    responses(
        (status = OK, description = "The authenticated user", body = UserResponse),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = crate::error::ProblemDetails, content_type = "application/problem+json"),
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
