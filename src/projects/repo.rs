use sqlx::PgPool;
use uuid::Uuid;

use super::Project;

pub async fn insert(pool: &PgPool, user_id: Uuid, name: &str) -> Result<Project, sqlx::Error> {
    sqlx::query_as::<_, Project>(
        "INSERT INTO projects (user_id, name)
         VALUES ($1, $2)
         RETURNING id, name, archived_at, created_at, updated_at",
    )
    .bind(user_id)
    .bind(name)
    .fetch_one(pool)
    .await
}

pub async fn find(pool: &PgPool, user_id: Uuid, id: Uuid) -> Result<Option<Project>, sqlx::Error> {
    sqlx::query_as::<_, Project>(
        "SELECT id, name, archived_at, created_at, updated_at
           FROM projects
          WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
}

pub async fn list(
    pool: &PgPool,
    user_id: Uuid,
    archived: Option<bool>,
    after: Option<&(String, Uuid)>,
    limit: i64,
) -> Result<Vec<Project>, sqlx::Error> {
    sqlx::query_as::<_, Project>(
        "SELECT id, name, archived_at, created_at, updated_at
           FROM projects
          WHERE user_id = $1
            AND ($2::bool IS NULL OR (archived_at IS NOT NULL) = $2)
            AND ($3::text IS NULL OR (lower(name), id) > (lower($3), $4))
          ORDER BY lower(name), id
          LIMIT $5",
    )
    .bind(user_id)
    .bind(archived)
    .bind(after.map(|(name, _)| name))
    .bind(after.map(|(_, id)| *id))
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn update(
    pool: &PgPool,
    user_id: Uuid,
    id: Uuid,
    name: Option<&str>,
    archived: Option<bool>,
) -> Result<Option<Project>, sqlx::Error> {
    sqlx::query_as::<_, Project>(
        "UPDATE projects
            SET name = coalesce($3, name),
                archived_at = CASE
                    WHEN $4::bool IS NULL THEN archived_at
                    WHEN $4 THEN coalesce(archived_at, now())
                    ELSE NULL
                END
          WHERE id = $1 AND user_id = $2
         RETURNING id, name, archived_at, created_at, updated_at",
    )
    .bind(id)
    .bind(user_id)
    .bind(name)
    .bind(archived)
    .fetch_optional(pool)
    .await
}

/// Deletes the project in one transaction. It locks the project, then its
/// entries in id order, and only then deletes. `ON DELETE SET NULL` would
/// otherwise update the entries in scan order and deadlock with a tag delete.
pub async fn delete(pool: &PgPool, user_id: Uuid, id: Uuid) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;

    let exists = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM projects
          WHERE id = $1 AND user_id = $2
            FOR UPDATE",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    if !exists {
        return Ok(false);
    }

    sqlx::query(
        "SELECT id FROM time_entries
          WHERE user_id = $1 AND project_id = $2
          ORDER BY id
            FOR UPDATE",
    )
    .bind(user_id)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM projects WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    Ok(true)
}
