use std::sync::Arc;

use sqlx::PgPool;

use crate::{auth::password::Hasher, config::Config};

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub hasher: Hasher,
}
