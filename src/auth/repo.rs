use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::{ApiToken, extractor::AuthUser};
use crate::users::User;

/// Stores a session that expires `ttl` after the database's `now()`, only if
/// the user's password hash is still `verified_hash`. Returns the expiry, or
/// None when the hash changed and nothing was stored.
pub async fn insert_session(
    pool: &PgPool,
    user_id: Uuid,
    verified_hash: &str,
    token_hash: &[u8],
    ttl: TimeDelta,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    // FOR SHARE conflicts with the UPDATE in `change_password`. The plain
    // foreign key lock does not, so without it a login could slip in between
    // the update and the revocation.
    sqlx::query_scalar(
        "INSERT INTO auth_tokens (user_id, kind, name, token_hash, expires_at)
         SELECT id, 'session', 'session', $3, now() + $4::interval
           FROM users
          WHERE id = $1 AND password_hash = $2
            FOR SHARE
         RETURNING expires_at",
    )
    .bind(user_id)
    .bind(verified_hash)
    .bind(token_hash)
    .bind(ttl)
    .fetch_optional(pool)
    .await
}

/// Sets a new password hash and revokes every other token of the user. Returns
/// false, and changes nothing, if the stored hash is no longer `old_hash`.
pub async fn change_password(
    pool: &PgPool,
    user_id: Uuid,
    old_hash: &str,
    new_hash: &str,
    keep_token_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;

    // The update comes first. It waits for a login holding the row lock, so
    // the revocation below sees that login's token.
    let updated = sqlx::query(
        "UPDATE users SET password_hash = $3
         WHERE id = $1 AND password_hash = $2",
    )
    .bind(user_id)
    .bind(old_hash)
    .bind(new_hash)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        return Ok(false);
    }

    sqlx::query(
        "UPDATE auth_tokens SET revoked_at = now()
         WHERE user_id = $1 AND id <> $2 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .bind(keep_token_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(true)
}

/// Sets a new email. Returns `None`, and changes nothing, if the stored
/// password hash is no longer `verified_hash`.
pub async fn change_email(
    pool: &PgPool,
    user_id: Uuid,
    verified_hash: &str,
    email: &str,
) -> Result<Option<User>, sqlx::Error> {
    sqlx::query_as::<_, User>(
        "UPDATE users SET email = $3
          WHERE id = $1 AND password_hash = $2
         RETURNING id, email, display_name, password_hash, timezone,
                   week_start, created_at, updated_at",
    )
    .bind(user_id)
    .bind(verified_hash)
    .bind(email)
    .fetch_optional(pool)
    .await
}

pub async fn find_active_token(
    pool: &PgPool,
    token_hash: &[u8],
) -> Result<Option<AuthUser>, sqlx::Error> {
    sqlx::query_as::<_, AuthUser>(
        "SELECT user_id, id AS token_id, kind
           FROM auth_tokens
          WHERE token_hash = $1
            AND revoked_at IS NULL
            AND (expires_at IS NULL OR expires_at > now())",
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await
}

pub async fn revoke_token(pool: &PgPool, token_id: Uuid, user_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE auth_tokens SET revoked_at = now()
         WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL",
    )
    .bind(token_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(())
}

/// Stores an API token if the session `session_id` is still active. Returns
/// `None`, and stores nothing, when it was revoked or expired.
pub async fn insert_api_token(
    pool: &PgPool,
    user_id: Uuid,
    session_id: Uuid,
    name: &str,
    token_hash: &[u8],
    expires_in_days: i32,
) -> Result<Option<ApiToken>, sqlx::Error> {
    let mut tx = pool.begin().await?;

    // Waits for an uncommitted password change so the next statement sees its
    // revocations, and a later change revokes this token. In one statement the
    // recheck after the wait would see only the locked row, not the session.
    sqlx::query("SELECT FROM users WHERE id = $1 FOR SHARE")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    let token = sqlx::query_as::<_, ApiToken>(
        "INSERT INTO auth_tokens (user_id, kind, name, token_hash, expires_at)
         SELECT $1, 'api', $3, $4, now() + make_interval(days => $5)
          WHERE EXISTS (
                SELECT FROM auth_tokens
                 WHERE id = $2 AND user_id = $1
                   AND revoked_at IS NULL
                   AND (expires_at IS NULL OR expires_at > now()))
         RETURNING id, name, created_at, expires_at",
    )
    .bind(user_id)
    .bind(session_id)
    .bind(name)
    .bind(token_hash)
    .bind(expires_in_days)
    .fetch_optional(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(token)
}

/// Returns the user's active API tokens, newest first.
pub async fn list_api_tokens(
    pool: &PgPool,
    user_id: Uuid,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<ApiToken>, sqlx::Error> {
    sqlx::query_as::<_, ApiToken>(
        "SELECT id, name, created_at, expires_at
           FROM auth_tokens
          WHERE user_id = $1 AND kind = 'api'
            AND revoked_at IS NULL AND expires_at > now()
            AND ($2::uuid IS NULL OR id < $2)
          ORDER BY id DESC
          LIMIT $3",
    )
    .bind(user_id)
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Revokes one of the user's active API tokens. Returns false if there is none
/// with that id.
pub async fn revoke_api_token(
    pool: &PgPool,
    token_id: Uuid,
    user_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE auth_tokens SET revoked_at = now()
          WHERE id = $1 AND user_id = $2 AND kind = 'api'
            AND revoked_at IS NULL AND expires_at > now()",
    )
    .bind(token_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(result.rows_affected() == 1)
}

pub async fn delete_stale_tokens(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "DELETE FROM auth_tokens
         WHERE revoked_at IS NOT NULL
            OR expires_at <= now()",
    )
    .execute(pool)
    .await?;

    Ok(result.rows_affected())
}
