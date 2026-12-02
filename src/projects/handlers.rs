use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    auth::extractor::AuthUser,
    error::{AppError, ProblemDetails},
    extract::{AppJson, AppQuery},
    pagination::{Page, PageParams},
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

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListProjectsQuery {
    /// `true`: only archived projects. `false`: only active ones. None: all.
    archived: Option<bool>,
}

#[utoipa::path(
    get,
    path = "/",
    tag = "projects",
    security(("bearer" = [])),
    params(ListProjectsQuery, PageParams),
    responses(
        (status = OK, description = "Projects ordered by name (case-insensitive)", body = Page<ProjectResponse>),
        (status = BAD_REQUEST, description = "Invalid query parameter or cursor",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn list(
    State(state): State<AppState>,
    auth: AuthUser,
    AppQuery(query): AppQuery<ListProjectsQuery>,
    AppQuery(page): AppQuery<PageParams>,
) -> Result<Json<Page<ProjectResponse>>, AppError> {
    let limit = page.limit();
    let after = page.after::<(String, Uuid)>()?;

    let rows = repo::list(
        &state.pool,
        auth.user_id,
        query.archived,
        after.as_ref(),
        i64::from(limit) + 1,
    )
    .await?;

    Ok(Json(Page::from_rows(rows, limit, |p| {
        (p.name.clone(), p.id)
    })))
}
