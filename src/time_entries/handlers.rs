use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use sqlx::PgConnection;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    auth::extractor::AuthUser,
    error::{AppError, ProblemDetails},
    extract::{AppJson, AppPath, AppQuery, present},
    pagination::{Page, PageParams},
    state::AppState,
    time_entries::{self, Description, TimeEntry, TimeEntryResponse, repo},
};

/// The partial unique index that allows one running entry per user.
const ONE_RUNNING: &str = "one_running_timer_per_user";
/// The CHECK `stopped_at IS NULL OR stopped_at > started_at`.
const STOPPED_AFTER_STARTED: &str = "time_entries_stopped_after_started";
const STOPPED_AFTER_STARTED_DETAIL: &str = "stopped_at must be after started_at";

fn not_found() -> AppError {
    AppError::NotFound {
        resource: "time entry",
    }
}

fn project_archived() -> AppError {
    AppError::Conflict("project is archived".to_owned())
}

/// Returns whether the user's project is archived; 404 if there is no such
/// project.
async fn check_project(
    conn: &mut PgConnection,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<bool, AppError> {
    repo::lock_project(conn, user_id, project_id)
        .await?
        .ok_or(AppError::NotFound {
            resource: "project",
        })
}

/// Replaces the entry's tags. 404 if any id is not one of the user's tags.
/// Duplicate ids count once.
async fn set_tags(
    conn: &mut PgConnection,
    user_id: Uuid,
    entry_id: Uuid,
    tag_ids: &[Uuid],
) -> Result<(), AppError> {
    let mut ids = tag_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();

    let found = repo::replace_tags(conn, user_id, entry_id, &ids).await?;
    if usize::try_from(found).ok() != Some(ids.len()) {
        return Err(AppError::NotFound { resource: "tag" });
    }

    Ok(())
}

/// Inserts an entry with its tags in one transaction and reads it back.
async fn insert_entry(
    state: &AppState,
    user_id: Uuid,
    new: &repo::NewEntry<'_>,
    tag_ids: &[Uuid],
    insert_error: fn(sqlx::Error) -> AppError,
) -> Result<TimeEntry, AppError> {
    let mut tx = state.pool.begin().await?;

    if let Some(project_id) = new.project_id
        && check_project(&mut tx, user_id, project_id).await?
    {
        return Err(project_archived());
    }

    let id = repo::insert(&mut tx, user_id, new)
        .await
        .map_err(insert_error)?;
    if !tag_ids.is_empty() {
        set_tags(&mut tx, user_id, id, tag_ids).await?;
    }

    let entry = repo::find(&mut *tx, user_id, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;

    Ok(entry)
}

type Created = (
    StatusCode,
    [(header::HeaderName, String); 1],
    Json<TimeEntryResponse>,
);

fn created(entry: TimeEntry) -> Created {
    let location = format!("{}/{}", time_entries::PATH, entry.id);
    (
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(entry.into()),
    )
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateTimeEntryRequest {
    /// One of the user's active projects, or `null` for none.
    #[serde(default)]
    project_id: Option<Uuid>,
    /// Multi-line. Trimmed; `\r\n` and `\r` become `\n`. Defaults to `""`.
    #[serde(default)]
    #[schema(value_type = String, max_length = 3000, pattern = r"^[^\x00-\x08\x0B\x0C\x0E-\x1F\x7F-\x9F]*$")]
    description: Description,
    /// The entry's tags. Duplicates count once.
    #[serde(default)]
    tag_ids: Vec<Uuid>,
    started_at: DateTime<Utc>,
    /// Must be after `started_at`. Running entries come from `POST /start`.
    stopped_at: DateTime<Utc>,
}

#[utoipa::path(
    post,
    path = "/",
    tag = "time entries",
    security(("bearer" = [])),
    request_body = CreateTimeEntryRequest,
    responses(
        (status = CREATED, description = "Stopped time entry created", body = TimeEntryResponse,
            headers(("Location" = String, description = "URL of the new time entry"))),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such project or tag for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "The project is archived",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Missing, unknown or invalid fields, or stopped_at not after started_at",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    auth: AuthUser,
    AppJson(req): AppJson<CreateTimeEntryRequest>,
) -> Result<Created, AppError> {
    if req.stopped_at <= req.started_at {
        return Err(AppError::Validation(
            STOPPED_AFTER_STARTED_DETAIL.to_owned(),
        ));
    }

    let new = repo::NewEntry {
        project_id: req.project_id,
        description: req.description.as_str(),
        started_at: Some(req.started_at),
        stopped_at: Some(req.stopped_at),
    };
    let entry = insert_entry(&state, auth.user_id, &new, &req.tag_ids, AppError::from).await?;

    Ok(created(entry))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StartTimerRequest {
    /// One of the user's active projects, or `null` for none.
    #[serde(default)]
    project_id: Option<Uuid>,
    /// Multi-line. Trimmed; `\r\n` and `\r` become `\n`. Defaults to `""`.
    #[serde(default)]
    #[schema(value_type = String, max_length = 3000, pattern = r"^[^\x00-\x08\x0B\x0C\x0E-\x1F\x7F-\x9F]*$")]
    description: Description,
    /// The entry's tags. Duplicates count once.
    #[serde(default)]
    tag_ids: Vec<Uuid>,
}

#[utoipa::path(
    post,
    path = "/start",
    tag = "time entries",
    security(("bearer" = [])),
    request_body = StartTimerRequest,
    responses(
        (status = CREATED, description = "Timer started now (server clock)", body = TimeEntryResponse,
            headers(("Location" = String, description = "URL of the new time entry"))),
        (status = BAD_REQUEST, description = "Malformed JSON",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such project or tag for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "A timer is already running, or the project is archived",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Unknown or invalid fields",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn start(
    State(state): State<AppState>,
    auth: AuthUser,
    AppJson(req): AppJson<StartTimerRequest>,
) -> Result<Created, AppError> {
    let new = repo::NewEntry {
        project_id: req.project_id,
        description: req.description.as_str(),
        started_at: None,
        stopped_at: None,
    };
    let entry = insert_entry(&state, auth.user_id, &new, &req.tag_ids, |err| {
        AppError::conflict_on(err, ONE_RUNNING, "a timer is already running")
    })
    .await?;

    Ok(created(entry))
}

#[utoipa::path(
    post,
    path = "/stop",
    tag = "time entries",
    security(("bearer" = [])),
    responses(
        (status = OK, description = "The running timer, stopped now (server clock)", body = TimeEntryResponse),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "No timer is running",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "The timer's started_at is in the future",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn stop(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<TimeEntryResponse>, AppError> {
    let entry = repo::stop_running(&state.pool, auth.user_id)
        .await
        .map_err(|err| {
            AppError::invalid_on(err, STOPPED_AFTER_STARTED, STOPPED_AFTER_STARTED_DETAIL)
        })?
        .ok_or_else(|| AppError::Conflict("no timer is running".to_owned()))?;

    Ok(Json(entry.into()))
}

#[utoipa::path(
    get,
    path = "/current",
    tag = "time entries",
    security(("bearer" = [])),
    responses(
        (status = OK, description = "The running timer", body = TimeEntryResponse),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No timer is running",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn current(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<TimeEntryResponse>, AppError> {
    let entry = repo::find_running(&state.pool, auth.user_id)
        .await?
        .ok_or(AppError::NotFound {
            resource: "running timer",
        })?;

    Ok(Json(entry.into()))
}

#[utoipa::path(
    get,
    path = "/{id}",
    tag = "time entries",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Time entry id")),
    responses(
        (status = OK, description = "The time entry", body = TimeEntryResponse),
        (status = BAD_REQUEST, description = "The id is not a valid UUID",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such time entry for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn get(
    State(state): State<AppState>,
    auth: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<Json<TimeEntryResponse>, AppError> {
    let entry = repo::find(&state.pool, auth.user_id, id)
        .await?
        .ok_or_else(not_found)?;

    Ok(Json(entry.into()))
}

/// Dates outside this range are rejected: Postgres cannot turn every date
/// chrono parses into a timestamp.
const MIN_DATE: NaiveDate = NaiveDate::from_ymd_opt(1, 1, 1).unwrap();
const MAX_DATE: NaiveDate = NaiveDate::from_ymd_opt(9999, 12, 31).unwrap();

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListTimeEntriesQuery {
    /// First day (inclusive) in the user's timezone. Entries count on the day
    /// they started.
    #[param(value_type = Option<NaiveDate>, example = "2026-03-29")]
    from: Option<NaiveDate>,
    /// Last day (inclusive) in the user's timezone.
    #[param(value_type = Option<NaiveDate>, example = "2026-03-29")]
    to: Option<NaiveDate>,
    /// Only entries on this project.
    project_id: Option<Uuid>,
    /// Only entries with this tag.
    tag_id: Option<Uuid>,
}

#[utoipa::path(
    get,
    path = "/",
    tag = "time entries",
    security(("bearer" = [])),
    params(ListTimeEntriesQuery, PageParams),
    responses(
        (status = OK, description = "Time entries, newest start first", body = Page<TimeEntryResponse>),
        (status = BAD_REQUEST, description = "Invalid query parameter or cursor, or from after to",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn list(
    State(state): State<AppState>,
    auth: AuthUser,
    AppQuery(query): AppQuery<ListTimeEntriesQuery>,
    AppQuery(page): AppQuery<PageParams>,
) -> Result<Json<Page<TimeEntryResponse>>, AppError> {
    for date in [query.from, query.to].into_iter().flatten() {
        if !(MIN_DATE..=MAX_DATE).contains(&date) {
            return Err(AppError::BadRequest(format!(
                "dates must be between {MIN_DATE} and {MAX_DATE}"
            )));
        }
    }
    if let (Some(from), Some(to)) = (query.from, query.to)
        && from > to
    {
        return Err(AppError::BadRequest("from must not be after to".to_owned()));
    }

    let limit = page.limit();
    let after = page.after::<(DateTime<Utc>, Uuid)>()?;
    let filter = repo::Filter {
        from: query.from,
        to: query.to,
        project_id: query.project_id,
        tag_id: query.tag_id,
    };

    let rows = repo::list(
        &state.pool,
        auth.user_id,
        &filter,
        after.as_ref(),
        i64::from(limit) + 1,
    )
    .await?;

    Ok(Json(Page::from_rows(rows, limit, |e| (e.started_at, e.id))))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateTimeEntryRequest {
    /// One of the user's projects, or `null` to remove it. Moving the entry to
    /// an archived project is a conflict.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Uuid>)]
    project_id: Option<Option<Uuid>>,
    /// Multi-line. Trimmed; `\r\n` and `\r` become `\n`. `""` clears it.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = String, max_length = 3000, pattern = r"^[^\x00-\x08\x0B\x0C\x0E-\x1F\x7F-\x9F]*$")]
    description: Option<Description>,
    /// Replaces the whole tag set; `[]` removes every tag.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Vec<Uuid>)]
    tag_ids: Option<Vec<Uuid>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = DateTime<Utc>)]
    started_at: Option<DateTime<Utc>>,
    /// Setting it stops a running entry. It cannot be cleared.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = DateTime<Utc>)]
    stopped_at: Option<DateTime<Utc>>,
}

#[utoipa::path(
    patch,
    path = "/{id}",
    tag = "time entries",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Time entry id")),
    request_body = UpdateTimeEntryRequest,
    responses(
        (status = OK, description = "Time entry updated; omitted fields are unchanged", body = TimeEntryResponse),
        (status = BAD_REQUEST, description = "Malformed JSON or invalid id",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such time entry, project or tag for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "The new project is archived",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNPROCESSABLE_ENTITY, description = "Unknown, null or invalid fields, or stopped_at not after started_at",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    auth: AuthUser,
    AppPath(id): AppPath<Uuid>,
    AppJson(req): AppJson<UpdateTimeEntryRequest>,
) -> Result<Json<TimeEntryResponse>, AppError> {
    let mut tx = state.pool.begin().await?;

    let new_project = req.project_id.flatten();
    let archived = match new_project {
        Some(project_id) => check_project(&mut tx, auth.user_id, project_id).await?,
        None => false,
    };

    let changes = repo::Changes {
        project_id: req.project_id,
        description: req.description.as_ref().map(Description::as_str),
        started_at: req.started_at,
        stopped_at: req.stopped_at,
    };
    let (id, old_project) = repo::update(&mut tx, auth.user_id, id, &changes)
        .await
        .map_err(|err| {
            AppError::invalid_on(err, STOPPED_AFTER_STARTED, STOPPED_AFTER_STARTED_DETAIL)
        })?
        .ok_or_else(not_found)?;

    if archived && old_project != new_project {
        return Err(project_archived());
    }

    if let Some(tag_ids) = &req.tag_ids {
        set_tags(&mut tx, auth.user_id, id, tag_ids).await?;
    }

    let entry = repo::find(&mut *tx, auth.user_id, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;

    Ok(Json(entry.into()))
}

#[utoipa::path(
    delete,
    path = "/{id}",
    tag = "time entries",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Time entry id")),
    responses(
        (status = NO_CONTENT, description = "Time entry deleted, running or not"),
        (status = BAD_REQUEST, description = "The id is not a valid UUID",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such time entry for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
    ),
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: AuthUser,
    AppPath(id): AppPath<Uuid>,
) -> Result<StatusCode, AppError> {
    if !repo::delete(&state.pool, auth.user_id, id).await? {
        return Err(not_found());
    }

    Ok(StatusCode::NO_CONTENT)
}
