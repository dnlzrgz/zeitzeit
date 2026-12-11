mod handlers;
pub mod repo;
pub mod week_start;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{error::AppError, name::Name, state::AppState};

pub use week_start::WeekStart;

pub type DisplayName = Name<254>;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(handlers::me, handlers::update_me))
}

#[derive(sqlx::FromRow)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub password_hash: String,
    pub timezone: String,
    #[sqlx(try_from = "i16")]
    pub week_start: WeekStart,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct UserResponse {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub timezone: String,
    pub week_start: WeekStart,
    pub created_at: DateTime<Utc>,
}

impl From<User> for UserResponse {
    fn from(u: User) -> Self {
        Self {
            id: u.id,
            email: u.email,
            display_name: u.display_name,
            timezone: u.timezone,
            week_start: u.week_start,
            created_at: u.created_at,
        }
    }
}

/// Rejects a timezone name that Postgres does not list in `pg_timezone_names`.
pub async fn validate_timezone(pool: &PgPool, name: &str) -> Result<(), AppError> {
    if repo::timezone_exists(pool, name).await? {
        Ok(())
    } else {
        Err(AppError::Validation(
            "timezone: unknown IANA timezone".to_owned(),
        ))
    }
}

pub fn normalize_email(raw: &str) -> String {
    raw.trim().to_lowercase()
}
