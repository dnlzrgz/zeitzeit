use chrono::{DateTime, NaiveDate, Utc};
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::TimeEntry;

/// Columns of `TimeEntry`, for a query on `time_entries e`.
macro_rules! columns {
    () => {
        "e.id, e.project_id, e.description, e.started_at, e.stopped_at,
         e.created_at, e.updated_at,
         array(SELECT t.tag_id FROM time_entry_tags t
                WHERE t.time_entry_id = e.id
                ORDER BY t.tag_id) AS tag_ids"
    };
}

/// Why a write failed.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("no such project for this user")]
    ProjectNotFound,
    #[error("project is archived")]
    ProjectArchived,
    #[error("no such tag for this user")]
    TagNotFound,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// Returns whether the user's project is archived and locks it so it cannot be
/// archived or deleted before the write commits.
async fn lock_project(
    conn: &mut PgConnection,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<bool, WriteError> {
    sqlx::query_scalar(
        "SELECT archived_at IS NOT NULL
           FROM projects
          WHERE id = $1 AND user_id = $2
            FOR SHARE",
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_optional(conn)
    .await?
    .ok_or(WriteError::ProjectNotFound)
}

/// Sorts `tag_ids` and drops duplicates.
fn distinct(tag_ids: &[Uuid]) -> Vec<Uuid> {
    let mut ids = tag_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Locks the user's tags in id order so they cannot be deleted before the
/// write commits. `ids` must be sorted and distinct. Deleting a tag locks the
/// tag first and then its entries, so this must run before the entry is written.
async fn lock_tags(conn: &mut PgConnection, user_id: Uuid, ids: &[Uuid]) -> Result<(), WriteError> {
    let locked: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM tags
          WHERE user_id = $1 AND id = ANY($2)
          ORDER BY id
            FOR SHARE",
    )
    .bind(user_id)
    .bind(ids)
    .fetch_all(conn)
    .await?;

    if locked.len() == ids.len() {
        Ok(())
    } else {
        Err(WriteError::TagNotFound)
    }
}

pub struct NewEntry<'a> {
    pub project_id: Option<Uuid>,
    pub description: &'a str,
    /// Duplicates count once.
    pub tag_ids: &'a [Uuid],
    /// `None` means the database's `now()`, for timers.
    pub started_at: Option<DateTime<Utc>>,
    /// `None` while running.
    pub stopped_at: Option<DateTime<Utc>>,
}

/// Inserts an entry with its tags in one transaction and reads it back.
pub async fn create(
    pool: &PgPool,
    user_id: Uuid,
    new: &NewEntry<'_>,
) -> Result<TimeEntry, WriteError> {
    let mut tx = pool.begin().await?;

    if let Some(project_id) = new.project_id
        && lock_project(&mut tx, user_id, project_id).await?
    {
        return Err(WriteError::ProjectArchived);
    }

    let tag_ids = distinct(new.tag_ids);
    lock_tags(&mut tx, user_id, &tag_ids).await?;

    let id = insert(&mut tx, user_id, new).await?;
    if !tag_ids.is_empty() {
        replace_tags(&mut tx, user_id, id, &tag_ids).await?;
    }

    let entry = find(&mut *tx, user_id, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;

    Ok(entry)
}

async fn insert(
    conn: &mut PgConnection,
    user_id: Uuid,
    new: &NewEntry<'_>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO time_entries (user_id, project_id, description, started_at, stopped_at)
         VALUES ($1, $2, $3, coalesce($4, now()), $5)
         RETURNING id",
    )
    .bind(user_id)
    .bind(new.project_id)
    .bind(new.description)
    .bind(new.started_at)
    .bind(new.stopped_at)
    .fetch_one(conn)
    .await
}

/// Makes `tag_ids` the entry's whole tag set. They must be sorted, distinct,
/// locked with `lock_tags` and belong to the user.
async fn replace_tags(
    conn: &mut PgConnection,
    user_id: Uuid,
    entry_id: Uuid,
    tag_ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH removed AS (
             DELETE FROM time_entry_tags
              WHERE time_entry_id = $1 AND user_id = $2 AND tag_id <> ALL($3)
         )
         INSERT INTO time_entry_tags (time_entry_id, tag_id, user_id)
         SELECT $1, id, $2 FROM unnest($3) AS id
         ON CONFLICT DO NOTHING",
    )
    .bind(entry_id)
    .bind(user_id)
    .bind(tag_ids)
    .execute(conn)
    .await?;

    Ok(())
}

pub async fn find(
    executor: impl PgExecutor<'_>,
    user_id: Uuid,
    id: Uuid,
) -> Result<Option<TimeEntry>, sqlx::Error> {
    sqlx::query_as::<_, TimeEntry>(concat!(
        "SELECT ",
        columns!(),
        " FROM time_entries e
         WHERE e.id = $1 AND e.user_id = $2"
    ))
    .bind(id)
    .bind(user_id)
    .fetch_optional(executor)
    .await
}

pub async fn find_running(pool: &PgPool, user_id: Uuid) -> Result<Option<TimeEntry>, sqlx::Error> {
    sqlx::query_as::<_, TimeEntry>(concat!(
        "SELECT ",
        columns!(),
        " FROM time_entries e
         WHERE e.user_id = $1 AND e.stopped_at IS NULL"
    ))
    .bind(user_id)
    .fetch_optional(pool)
    .await
}

pub struct Filter {
    /// First local day, inclusive, in the user's timezone.
    pub from: Option<NaiveDate>,
    /// Last local day, inclusive, in the user's timezone.
    pub to: Option<NaiveDate>,
    pub project_id: Option<Uuid>,
    pub tag_id: Option<Uuid>,
}

/// Newest first. An entry belongs to the local day it started on, even if it
/// runs past midnight. Local midnight is converted with the user's timezone
/// by Postgres, so days that are 23 or 25 hours long (DST) are whole.
pub async fn list(
    pool: &PgPool,
    user_id: Uuid,
    filter: &Filter,
    after: Option<&(DateTime<Utc>, Uuid)>,
    limit: i64,
) -> Result<Vec<TimeEntry>, sqlx::Error> {
    sqlx::query_as::<_, TimeEntry>(concat!(
        "SELECT ",
        columns!(),
        " FROM time_entries e
          JOIN users u ON u.id = e.user_id
         WHERE e.user_id = $1
           AND ($2::date IS NULL
                OR e.started_at >= $2::date::timestamp AT TIME ZONE u.timezone)
           AND ($3::date IS NULL
                OR e.started_at < ($3::date + 1)::timestamp AT TIME ZONE u.timezone)
           AND ($4::uuid IS NULL OR e.project_id = $4)
           AND ($5::uuid IS NULL OR EXISTS (
                SELECT FROM time_entry_tags t
                 WHERE t.time_entry_id = e.id AND t.tag_id = $5))
           AND ($6::timestamptz IS NULL OR (e.started_at, e.id) < ($6, $7))
         ORDER BY e.started_at DESC, e.id DESC
         LIMIT $8"
    ))
    .bind(user_id)
    .bind(filter.from)
    .bind(filter.to)
    .bind(filter.project_id)
    .bind(filter.tag_id)
    .bind(after.map(|(started_at, _)| *started_at))
    .bind(after.map(|(_, id)| *id))
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// `None` fields are left unchanged.
pub struct Changes<'a> {
    /// `Some(None)` removes the project.
    pub project_id: Option<Option<Uuid>>,
    pub description: Option<&'a str>,
    /// Replaces the whole tag set. Duplicates count once.
    pub tag_ids: Option<&'a [Uuid]>,
    pub started_at: Option<DateTime<Utc>>,
    pub stopped_at: Option<DateTime<Utc>>,
}

/// Applies `changes` in one transaction and reads the entry back. `None` if
/// the user has no such entry.
pub async fn update(
    pool: &PgPool,
    user_id: Uuid,
    id: Uuid,
    changes: &Changes<'_>,
) -> Result<Option<TimeEntry>, WriteError> {
    let mut tx = pool.begin().await?;

    let new_project = changes.project_id.flatten();
    let archived = match new_project {
        Some(project_id) => lock_project(&mut tx, user_id, project_id).await?,
        None => false,
    };

    let tag_ids = changes.tag_ids.map(distinct);
    if let Some(tag_ids) = &tag_ids {
        lock_tags(&mut tx, user_id, tag_ids).await?;
    }

    let Some(old_project) = update_row(&mut tx, user_id, id, changes).await? else {
        return Ok(None);
    };
    // Entries can stay on a project archived later, but can't move onto one.
    if archived && old_project != new_project {
        return Err(WriteError::ProjectArchived);
    }

    if let Some(tag_ids) = &tag_ids {
        replace_tags(&mut tx, user_id, id, tag_ids).await?;
    }

    let entry = find(&mut *tx, user_id, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;

    Ok(Some(entry))
}

/// Updates the entry's columns (not its tags). Returns its project before the
/// update, or `None` if the user has no such entry.
async fn update_row(
    conn: &mut PgConnection,
    user_id: Uuid,
    id: Uuid,
    changes: &Changes<'_>,
) -> Result<Option<Option<Uuid>>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE time_entries
            SET project_id = CASE WHEN $3 THEN $4 ELSE project_id END,
                description = coalesce($5, description),
                started_at = coalesce($6, started_at),
                stopped_at = coalesce($7, stopped_at)
          WHERE id = $1 AND user_id = $2
         RETURNING old.project_id",
    )
    .bind(id)
    .bind(user_id)
    .bind(changes.project_id.is_some())
    .bind(changes.project_id.flatten())
    .bind(changes.description)
    .bind(changes.started_at)
    .bind(changes.stopped_at)
    .fetch_optional(conn)
    .await
}

/// Stops the running timer at the database's `now()`. `None` if no timer is
/// running.
pub async fn stop_running(pool: &PgPool, user_id: Uuid) -> Result<Option<TimeEntry>, sqlx::Error> {
    sqlx::query_as::<_, TimeEntry>(concat!(
        "UPDATE time_entries e
            SET stopped_at = now()
          WHERE e.user_id = $1 AND e.stopped_at IS NULL
         RETURNING ",
        columns!()
    ))
    .bind(user_id)
    .fetch_optional(pool)
    .await
}

pub async fn delete(pool: &PgPool, user_id: Uuid, id: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "DELETE FROM time_entries
         WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(result.rows_affected() == 1)
}
