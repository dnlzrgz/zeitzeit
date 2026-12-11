use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    auth::extractor::AuthUser,
    error::{AppError, ProblemDetails},
    extract::{AppJson, AppPath, AppQuery, present},
    pagination::{Page, PageParams},
    state::AppState,
    tags::{self, TagName, TagResponse, repo},
};

/// The unique index on `(user_id, lower(name))`.
const NAME_UNIQUE: &str = "tags_user_name_uq";

fn name_conflict(err: sqlx::Error) -> AppError {
    AppError::conflict_on(err, NAME_UNIQUE, AppError::TagNameTaken)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateTagRequest {
    /// Surrounding whitespace is removed first. The limits apply to the trimmed value.
    #[schema(value_type = String, min_length = 1, max_length = 100, pattern = r"^[^\x00-\x1F\x7F-\x9F]*$", example = "billable")]
    name: TagName,
}

#[utoipa::path(
    post,
    path = "/",
    operation_id = "create_tag",
    tag = "tags",
    security(("bearer" = [])),
    request_body = CreateTagRequest,
    responses(
        (status = CREATED, description = "Tag created", body = TagResponse,
            headers(("Location" = String, description = "URL of the new tag"))),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "A tag with this name already exists, case-insensitive (`tag_name_taken`)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Missing, unknown or invalid fields",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    auth: AuthUser,
    AppJson(req): AppJson<CreateTagRequest>,
) -> Result<
    (
        StatusCode,
        [(header::HeaderName, String); 1],
        Json<TagResponse>,
    ),
    AppError,
> {
    let tag = repo::insert(&state.pool, auth.user_id, req.name.as_str())
        .await
        .map_err(name_conflict)?;
    let location = format!("{}/{}", tags::PATH, tag.id);

    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(tag.into()),
    ))
}

#[utoipa::path(
    get,
    path = "/{id}",
    operation_id = "get_tag",
    tag = "tags",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Tag id")),
    responses(
        (status = OK, description = "The tag", body = TagResponse),
        (status = BAD_REQUEST, description = "The id is not a valid UUID",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such tag for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn get(
    State(state): State<AppState>,
    auth: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<TagResponse>, AppError> {
    let tag = repo::find(&state.pool, auth.user_id, id)
        .await?
        .ok_or(AppError::NotFound { resource: "tag" })?;

    Ok(Json(tag.into()))
}

#[utoipa::path(
    get,
    path = "/",
    operation_id = "list_tags",
    tag = "tags",
    security(("bearer" = [])),
    params(PageParams),
    responses(
        (status = OK, description = "Tags ordered by name (case-insensitive)", body = Page<TagResponse>),
        (status = BAD_REQUEST, description = "Invalid query parameter, or invalid cursor (`invalid_cursor`)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn list(
    State(state): State<AppState>,
    auth: AuthUser,
    AppQuery(page): AppQuery<PageParams>,
) -> Result<Json<Page<TagResponse>>, AppError> {
    let limit = page.limit();
    let after = page.after::<(String, Uuid)>()?;

    let rows = repo::list(
        &state.pool,
        auth.user_id,
        after.as_ref(),
        i64::from(limit) + 1,
    )
    .await?;

    Ok(Json(Page::from_rows(rows, limit, |t| {
        (t.name.clone(), t.id)
    })))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateTagRequest {
    /// Surrounding whitespace is removed first. The limits apply to the trimmed value.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = String, min_length = 1, max_length = 100, pattern = r"^[^\x00-\x1F\x7F-\x9F]*$", example = "billable")]
    name: Option<TagName>,
}

#[utoipa::path(
    patch,
    path = "/{id}",
    operation_id = "update_tag",
    tag = "tags",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Tag id")),
    request_body = UpdateTagRequest,
    responses(
        (status = OK, description = "Tag updated. An omitted name is unchanged", body = TagResponse),
        (status = BAD_REQUEST, description = "Malformed JSON or invalid id",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such tag for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "A tag with this name already exists, case-insensitive (`tag_name_taken`)",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Unknown, null or invalid fields",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    auth: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(req): AppJson<UpdateTagRequest>,
) -> Result<Json<TagResponse>, AppError> {
    let tag = repo::update(
        &state.pool,
        auth.user_id,
        id,
        req.name.as_ref().map(TagName::as_str),
    )
    .await
    .map_err(name_conflict)?
    .ok_or(AppError::NotFound { resource: "tag" })?;

    Ok(Json(tag.into()))
}

#[utoipa::path(
    delete,
    path = "/{id}",
    operation_id = "delete_tag",
    tag = "tags",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Tag id")),
    responses(
        (status = NO_CONTENT, description = "Tag deleted and removed from every time entry"),
        (status = BAD_REQUEST, description = "The id is not a valid UUID",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such tag for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    if !repo::delete(&state.pool, auth.user_id, id).await? {
        return Err(AppError::NotFound { resource: "tag" });
    }

    Ok(StatusCode::NO_CONTENT)
}
