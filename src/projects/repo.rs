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
