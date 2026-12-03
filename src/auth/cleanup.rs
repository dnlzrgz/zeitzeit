use std::time::Duration;

use sqlx::PgPool;
use tokio::{task::JoinHandle, time};

use super::repo;

/// How often expired or revoked tokens are removed.
const PERIOD: Duration = Duration::from_secs(60 * 60);

/// Deletes expired and revoked tokens at startup and then every hour. Abort
/// the handle before closing the pool.
pub fn spawn(pool: PgPool) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = time::interval(PERIOD);
        interval.set_missed_tick_behavior(time::MissedTickBehavior::Delay);

        loop {
            interval.tick().await;
            match repo::delete_stale_tokens(&pool).await {
                Ok(0) => {}
                Ok(deleted) => tracing::info!(deleted, "deleted stale auth tokens"),
                Err(err) => tracing::error!(error = %err, "auth token cleanup failed"),
            }
        }
    })
}
