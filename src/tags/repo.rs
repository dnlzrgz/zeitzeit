use sqlx::PgPool;
use uuid::Uuid;

use super::Tag;

pub async fn insert(pool: &PgPool, user_id: Uuid, name: &str) -> Result<Tag, sqlx::Error> {
    sqlx::query_as::<_, Tag>(
        "INSERT INTO tags (user_id, name)
         VALUES ($1, $2)
         RETURNING id, name, created_at, updated_at",
    )
    .bind(user_id)
    .bind(name)
    .fetch_one(pool)
    .await
}

pub async fn find(pool: &PgPool, user_id: Uuid, id: Uuid) -> Result<Option<Tag>, sqlx::Error> {
    sqlx::query_as::<_, Tag>(
        "SELECT id, name, created_at, updated_at
           FROM tags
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
    after: Option<&(String, Uuid)>,
    limit: i64,
) -> Result<Vec<Tag>, sqlx::Error> {
    sqlx::query_as::<_, Tag>(
        "SELECT id, name, created_at, updated_at
           FROM tags
          WHERE user_id = $1
            AND ($2::text IS NULL OR (lower(name), id) > (lower($2), $3))
          ORDER BY lower(name), id
          LIMIT $4",
    )
    .bind(user_id)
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
) -> Result<Option<Tag>, sqlx::Error> {
    sqlx::query_as::<_, Tag>(
        "UPDATE tags
            SET name = coalesce($3, name)
          WHERE id = $1 AND user_id = $2
         RETURNING id, name, created_at, updated_at",
    )
    .bind(id)
    .bind(user_id)
    .bind(name)
    .fetch_optional(pool)
    .await
}

/// Also takes the tag off every time entry, which updates them. Locks the tag,
/// then its entries in id order, and only then deletes. Entry writes lock the
/// entry before its tag links, so letting the cascade take the links first
/// would deadlock with them.
pub async fn delete(pool: &PgPool, user_id: Uuid, id: Uuid) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;

    let exists = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM tags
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
          WHERE id IN (SELECT time_entry_id FROM time_entry_tags
                        WHERE tag_id = $1 AND user_id = $2)
          ORDER BY id
            FOR UPDATE",
    )
    .bind(id)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM tags WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    Ok(true)
}
