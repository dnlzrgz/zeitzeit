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
