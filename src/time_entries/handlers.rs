use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    auth::extractor::AuthUser,
    error::{AppError, ProblemDetails},
    extract::{AppJson, AppPath, AppQuery, present},
    pagination::{CursorKey, Page, PageParams},
    state::AppState,
    time_entries::{self, Description, TimeEntry, TimeEntryResponse, repo},
};

const ONE_RUNNING: &str = "one_running_timer_per_user";
/// The CHECK `stopped_at IS NULL OR stopped_at > started_at`.
const STOPPED_AFTER_STARTED: &str = "time_entries_stopped_after_started";
const STOPPED_AFTER_STARTED_DETAIL: &str = "stopped_at must be after started_at";

/// Postgres can't store every date chrono parses, and chrono writes years
/// past 9999 in a form that isn't RFC 3339, so years outside this range are
/// rejected. Timestamps are checked by their UTC year.
const MIN_YEAR: i32 = 1;
const MAX_YEAR: i32 = 9999;

fn in_range(timestamp: DateTime<Utc>) -> bool {
    (MIN_YEAR..=MAX_YEAR).contains(&timestamp.year())
}

impl CursorKey for (DateTime<Utc>, Uuid) {
    fn is_valid(&self) -> bool {
        in_range(self.0)
    }
}

/// Returns a 422 for the first given timestamp outside the range.
fn check_range(fields: [(&str, Option<DateTime<Utc>>); 2]) -> Result<(), AppError> {
    for (field, timestamp) in fields {
        if let Some(timestamp) = timestamp
            && !in_range(timestamp)
        {
            return Err(AppError::Validation(format!(
                "{field} must be in the years {MIN_YEAR} to {MAX_YEAR} (UTC)"
            )));
        }
    }
    Ok(())
}

fn not_found() -> AppError {
    AppError::NotFound {
        resource: "time entry",
    }
}

/// Maps a failed write to HTTP. `db` handles database errors, so each handler
/// can turn the constraint it expects into a specific error.
fn write_error(err: repo::WriteError, db: impl FnOnce(sqlx::Error) -> AppError) -> AppError {
    match err {
        repo::WriteError::ProjectNotFound => AppError::ProjectNotFound,
        repo::WriteError::ProjectArchived => AppError::ProjectArchived,
        repo::WriteError::TagNotFound => AppError::TagNotFound,
        repo::WriteError::Db(err) => db(err),
    }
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
    /// Multi-line. `\r\n` and `\r` become `\n`, then surrounding whitespace is
    /// removed. The limits apply to the trimmed value. Defaults to `""`.
    #[serde(default)]
    #[schema(value_type = String, max_length = 3000, pattern = r"^[^\x00-\x08\x0B\x0C\x0E-\x1F\x7F-\x9F]*$")]
    description: Description,
    /// The entry's tags. Duplicates count once.
    #[serde(default)]
    tag_ids: Vec<Uuid>,
    /// Years 1 to 9999 in UTC.
    started_at: DateTime<Utc>,
    /// Must be after `started_at`. Years 1 to 9999 in UTC. Running entries come
    /// from `POST /start`.
    stopped_at: DateTime<Utc>,
}

#[utoipa::path(
    post,
    path = "/",
    operation_id = "create_time_entry",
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
        (status = NOT_FOUND, description = "No such project (`project_not_found`) or tag (`tag_not_found`) for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "The project is archived (`project_archived`)",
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
    check_range([
        ("started_at", Some(req.started_at)),
        ("stopped_at", Some(req.stopped_at)),
    ])?;
    if req.stopped_at <= req.started_at {
        return Err(AppError::Validation(
            STOPPED_AFTER_STARTED_DETAIL.to_owned(),
        ));
    }

    let new = repo::NewEntry {
        project_id: req.project_id,
        description: req.description.as_str(),
        tag_ids: &req.tag_ids,
        started_at: Some(req.started_at),
        stopped_at: Some(req.stopped_at),
    };
    let entry = repo::create(&state.pool, auth.user_id, &new)
        .await
        .map_err(|err| write_error(err, AppError::from))?;

    Ok(created(entry))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StartTimerRequest {
    /// One of the user's active projects, or `null` for none.
    #[serde(default)]
    project_id: Option<Uuid>,
    /// Multi-line. `\r\n` and `\r` become `\n`, then surrounding whitespace is
    /// removed. The limits apply to the trimmed value. Defaults to `""`.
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
    operation_id = "start_timer",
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
        (status = NOT_FOUND, description = "No such project (`project_not_found`) or tag (`tag_not_found`) for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "A timer is already running (`timer_running`), or the project is archived (`project_archived`)",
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
        tag_ids: &req.tag_ids,
        started_at: None,
        stopped_at: None,
    };
    let entry = repo::create(&state.pool, auth.user_id, &new)
        .await
        .map_err(|err| {
            write_error(err, |err| {
                AppError::conflict_on(err, ONE_RUNNING, AppError::TimerRunning)
            })
        })?;

    Ok(created(entry))
}

#[utoipa::path(
    post,
    path = "/stop",
    operation_id = "stop_timer",
    tag = "time entries",
    security(("bearer" = [])),
    responses(
        (status = OK, description = "The running timer, stopped now (server clock)", body = TimeEntryResponse),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "No timer is running (`no_timer_running`)",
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
        .ok_or(AppError::NoTimerRunning)?;

    Ok(Json(entry.into()))
}

#[utoipa::path(
    get,
    path = "/current",
    operation_id = "get_current_timer",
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
    operation_id = "get_time_entry",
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

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListTimeEntriesQuery {
    /// First day (inclusive) in the user's timezone. Entries count on the day
    /// they started. Omit it for no lower bound. An empty value is a 400.
    #[param(value_type = Option<NaiveDate>, example = "2026-03-29")]
    from: Option<NaiveDate>,
    /// Last day (inclusive) in the user's timezone. Omit it for no upper bound.
    /// An empty value is a 400.
    #[param(value_type = Option<NaiveDate>, example = "2026-03-29")]
    to: Option<NaiveDate>,
    /// Only entries on this project. Omit it for all. An empty value is a 400.
    project_id: Option<Uuid>,
    /// Only entries with this tag. Omit it for all. An empty value is a 400.
    tag_id: Option<Uuid>,
}

#[utoipa::path(
    get,
    path = "/",
    operation_id = "list_time_entries",
    tag = "time entries",
    security(("bearer" = [])),
    params(ListTimeEntriesQuery, PageParams),
    responses(
        (status = OK, description = "Time entries, newest start first", body = Page<TimeEntryResponse>),
        (status = BAD_REQUEST, description = "Invalid query parameter, invalid cursor (`invalid_cursor`), or from after to",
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
        if !(MIN_YEAR..=MAX_YEAR).contains(&date.year()) {
            return Err(AppError::BadRequest(format!(
                "dates must be in the years {MIN_YEAR} to {MAX_YEAR}"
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
    /// Multi-line. `\r\n` and `\r` become `\n`, then surrounding whitespace is
    /// removed. The limits apply to the trimmed value. `""` clears it.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = String, max_length = 3000, pattern = r"^[^\x00-\x08\x0B\x0C\x0E-\x1F\x7F-\x9F]*$")]
    description: Option<Description>,
    /// Replaces the whole tag set. `[]` removes every tag.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Vec<Uuid>)]
    tag_ids: Option<Vec<Uuid>>,
    /// Years 1 to 9999 in UTC.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = DateTime<Utc>)]
    started_at: Option<DateTime<Utc>>,
    /// Setting it stops a running entry. It cannot be cleared. Years 1 to 9999
    /// in UTC.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = DateTime<Utc>)]
    stopped_at: Option<DateTime<Utc>>,
}

#[utoipa::path(
    patch,
    path = "/{id}",
    operation_id = "update_time_entry",
    tag = "time entries",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Time entry id")),
    request_body = UpdateTimeEntryRequest,
    responses(
        (status = OK, description = "Time entry updated. Omitted fields are unchanged", body = TimeEntryResponse),
        (status = BAD_REQUEST, description = "Malformed JSON or invalid id",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = UNAUTHORIZED, description = "Missing, invalid or expired token",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such time entry (`not_found`), project (`project_not_found`) or tag (`tag_not_found`) for this user",
            body = ProblemDetails, content_type = "application/problem+json"),
        (status = CONFLICT, description = "The new project is archived (`project_archived`)",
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
    check_range([
        ("started_at", req.started_at),
        ("stopped_at", req.stopped_at),
    ])?;

    let changes = repo::Changes {
        project_id: req.project_id,
        description: req.description.as_ref().map(Description::as_str),
        tag_ids: req.tag_ids.as_deref(),
        started_at: req.started_at,
        stopped_at: req.stopped_at,
    };
    let entry = repo::update(&state.pool, auth.user_id, id, &changes)
        .await
        .map_err(|err| {
            write_error(err, |err| {
                AppError::invalid_on(err, STOPPED_AFTER_STARTED, STOPPED_AFTER_STARTED_DETAIL)
            })
        })?
        .ok_or_else(not_found)?;

    Ok(Json(entry.into()))
}

#[utoipa::path(
    delete,
    path = "/{id}",
    operation_id = "delete_time_entry",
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
