use sqlx::PgPool;
use uuid::Uuid;

use super::{User, WeekStart};

pub struct NewUser<'a> {
    pub email: &'a str,
    pub display_name: &'a str,
    pub password_hash: &'a str,
    pub timezone: &'a str,
}

pub async fn insert(pool: &PgPool, new: &NewUser<'_>) -> Result<User, sqlx::Error> {
    sqlx::query_as::<_, User>(
        "INSERT INTO users (email, display_name, password_hash, timezone)
         VALUES ($1, $2, $3, $4)
         RETURNING id, email, display_name, password_hash, timezone,
                   week_start, created_at, updated_at",
    )
    .bind(new.email)
    .bind(new.display_name)
    .bind(new.password_hash)
    .bind(new.timezone)
    .fetch_one(pool)
    .await
}

/// Returns whether `name` is a zone name that `AT TIME ZONE` resolves, with
/// the exact spelling Postgres lists.
pub async fn timezone_exists(pool: &PgPool, name: &str) -> Result<bool, sqlx::Error> {
    // Postgres builds with system tzdata also list `posix/` and `right/`
    // variants, and the `right/` ones count leap seconds.
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT FROM pg_timezone_names
             WHERE name = $1 AND name !~ '^(posix|right)/')",
    )
    .bind(name)
    .fetch_one(pool)
    .await
}

pub async fn find_by_email(pool: &PgPool, email: &str) -> Result<Option<User>, sqlx::Error> {
    sqlx::query_as::<_, User>(
        "SELECT id, email, display_name, password_hash, timezone,
                week_start, created_at, updated_at
           FROM users WHERE email = $1",
    )
    .bind(email)
    .fetch_optional(pool)
    .await
}

pub async fn find_by_id(pool: &PgPool, id: Uuid) -> Result<Option<User>, sqlx::Error> {
    sqlx::query_as::<_, User>(
        "SELECT id, email, display_name, password_hash, timezone,
                week_start, created_at, updated_at
           FROM users WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn update(
    pool: &PgPool,
    id: Uuid,
    display_name: Option<&str>,
    timezone: Option<&str>,
    week_start: Option<WeekStart>,
) -> Result<Option<User>, sqlx::Error> {
    sqlx::query_as::<_, User>(
        "UPDATE users
            SET display_name = coalesce($2, display_name),
                timezone = coalesce($3, timezone),
                week_start = coalesce($4, week_start)
          WHERE id = $1
         RETURNING id, email, display_name, password_hash, timezone,
                   week_start, created_at, updated_at",
    )
    .bind(id)
    .bind(display_name)
    .bind(timezone)
    .bind(week_start.map(i16::from))
    .fetch_optional(pool)
    .await
}
