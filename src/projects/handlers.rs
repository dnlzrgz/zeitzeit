use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
};
use serde::{Deserialize, Deserializer};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    auth::extractor::AuthUser,
    error::{AppError, ProblemDetails},
    extract::{AppJson, AppPath, AppQuery},
    pagination::{Page, PageParams},
    projects::{self, ProjectName, ProjectResponse, repo},
    state::AppState,
};

/// The unique index on `(user_id, lower(name))`.
const NAME_UNIQUE: &str = "projects_user_name_uq";

fn name_conflict(err: sqlx::Error) -> AppError {
    AppError::conflict_on(err, NAME_UNIQUE, "a project with this name already exists")
}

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
        (status = CREATED, description = "Project created", body = ProjectResponse,
            headers(("Location" = String, description = "URL of the new project"))),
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
) -> Result<
    (
        StatusCode,
        [(header::HeaderName, String); 1],
        Json<ProjectResponse>,
    ),
    AppError,
> {
    let project = repo::insert(&state.pool, auth.user_id, req.name.as_str())
        .await
        .map_err(name_conflict)?;
    let location = format!("{}/{}", projects::PATH, project.id);

    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(project.into()),
    ))
}

#[utoipa::path(
    get,
    path = "/{id}",
    tag = "projects",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Project id")),
    responses(
        (status = OK, description = "The project", body = ProjectResponse),
        (status = BAD_REQUEST, description = "The id is not a valid UUID",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such project for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn get(
    State(state): State<AppState>,
    auth: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<ProjectResponse>, AppError> {
    let project = repo::find(&state.pool, auth.user_id, id)
        .await?
        .ok_or(AppError::NotFound {
            resource: "project",
        })?;

    Ok(Json(project.into()))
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

/// Missing means "leave unchanged"; null is rejected because neither field
/// can be cleared. `Option<T>` only would read null as missing.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateProjectRequest {
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = String, min_length = 1, max_length = 200, pattern = r"^[^\x00-\x1F\x7F-\x9F]*$", example = "ZeitZeit")]
    name: Option<ProjectName>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = bool)]
    archived: Option<bool>,
}

#[utoipa::path(
    patch,
    path = "/{id}",
    tag = "projects",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Project id")),
    request_body = UpdateProjectRequest,
    responses(
        (status = OK, description = "Project updated; omitted fields are unchanged", body = ProjectResponse),
        (status = BAD_REQUEST, description = "Malformed JSON or invalid id",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such project for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "A project with this name already exists (case-insensitive, archived projects included)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Unknown, null or invalid fields",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    auth: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(req): AppJson<UpdateProjectRequest>,
) -> Result<Json<ProjectResponse>, AppError> {
    let project = repo::update(
        &state.pool,
        auth.user_id,
        id,
        req.name.as_ref().map(ProjectName::as_str),
        req.archived,
    )
    .await
    .map_err(name_conflict)?
    .ok_or(AppError::NotFound {
        resource: "project",
    })?;

    Ok(Json(project.into()))
}

#[utoipa::path(
    delete,
    path = "/{id}",
    tag = "projects",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Project id")),
    responses(
        (status = NO_CONTENT, description = "Project deleted; its time entries are kept without a project"),
        (status = BAD_REQUEST, description = "The id is not a valid UUID",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such project for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    if !repo::delete(&state.pool, auth.user_id, id).await? {
        return Err(AppError::NotFound {
            resource: "project",
        });
    }

    Ok(StatusCode::NO_CONTENT)
}
