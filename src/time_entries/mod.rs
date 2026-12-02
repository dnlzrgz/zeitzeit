pub mod description;
mod handlers;
pub mod repo;

use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::state::AppState;

pub use description::Description;

pub const PATH: &str = "/api/v1/time-entries";

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(handlers::create, handlers::list))
        .routes(routes!(handlers::start))
        .routes(routes!(handlers::stop))
        .routes(routes!(handlers::current))
        .routes(routes!(handlers::get, handlers::update, handlers::delete))
}

#[derive(sqlx::FromRow)]
pub struct TimeEntry {
    pub id: Uuid,
    pub project_id: Option<Uuid>,
    pub description: String,
    pub tag_ids: Vec<Uuid>,
    pub started_at: DateTime<Utc>,
    pub stopped_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct TimeEntryResponse {
    pub id: Uuid,
    pub project_id: Option<Uuid>,
    pub description: String,
    /// Ordered by id.
    pub tag_ids: Vec<Uuid>,
    pub started_at: DateTime<Utc>,
    /// `null` while the timer runs.
    pub stopped_at: Option<DateTime<Utc>>,
    pub running: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<TimeEntry> for TimeEntryResponse {
    fn from(e: TimeEntry) -> Self {
        Self {
            id: e.id,
            project_id: e.project_id,
            description: e.description,
            tag_ids: e.tag_ids,
            started_at: e.started_at,
            stopped_at: e.stopped_at,
            running: e.stopped_at.is_none(),
            created_at: e.created_at,
            updated_at: e.updated_at,
        }
    }
}
