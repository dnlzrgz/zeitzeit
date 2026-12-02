use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{
    auth::extractor::AuthUser,
    error::{AppError, ProblemDetails},
    extract::AppJson,
    projects::{ProjectName, ProjectResponse, repo},
    state::AppState,
};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateProjectRequest {
    #[schema(value_type = String, min_length = 1, max_length = 200, pattern = r"^[^\x00-\x1F\x7F-\x9F]*$", example = "ZeitZeit")]
    name: ProjectName,
}

#[utoipa::path(
    post,
    path = "/",
    tag = "projects",
    security(("bearer" = [])),
    request_body = CreateProjectRequest,
    responses(
        (status = CREATED, description = "Project created", body = ProjectResponse),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "A project with this name already exists (case-insensitive, archived projects included)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Missing, unknown or invalid fields",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    auth: AuthUser,
    AppJson(req): AppJson<CreateProjectRequest>,
) -> Result<(StatusCode, Json<ProjectResponse>), AppError> {
    let project = repo::insert(&state.pool, auth.user_id, req.name.as_str()).await?;
    Ok((StatusCode::CREATED, Json(project.into())))
}
