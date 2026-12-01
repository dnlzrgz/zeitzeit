use std::sync::{Arc, LazyLock};

use anyhow::anyhow;
use argon2::{Argon2, PasswordHash, PasswordVerifier, password_hash::PasswordHasher};
use tokio::sync::Semaphore;

use crate::error::AppError;

static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| {
    Argon2::default()
        .hash_password(b"dummy password for timing")
        .expect("hashing a constant cannot fail")
        .to_string()
});

pub fn warm_up() {
    LazyLock::force(&DUMMY_HASH);
}

#[derive(Clone)]
pub struct Hasher {
    permits: Arc<Semaphore>,
}

impl Hasher {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(max_concurrent)),
        }
    }

    pub async fn verify(&self, password: String, stored: Option<String>) -> Result<bool, AppError> {
        self.run(move || {
            let user_exists = stored.is_some();
            let phc = stored.as_deref().unwrap_or(DUMMY_HASH.as_str());

            let parsed = PasswordHash::new(phc)
                .map_err(|err| anyhow!("stored password hash is malformed: {err}"))?;
            let matches = Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok();

            Ok(user_exists && matches)
        })
        .await
    }

    pub async fn hash(&self, password: String) -> Result<String, AppError> {
        self.run(move || {
            Argon2::default()
                .hash_password(password.as_bytes())
                .map(|hash| hash.to_string())
                .map_err(|err| anyhow!("password hashing failed: {err}"))
        })
        .await
    }

    async fn run<T, F>(&self, work: F) -> Result<T, AppError>
    where
        F: FnOnce() -> anyhow::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(|err| anyhow!("hash limiter closed: {err}"))?;

        let result = tokio::task::spawn_blocking(move || {
            // The permit must stay held until Argon2 is done.
            let _permit = permit;
            work()
        })
        .await
        .map_err(|err| anyhow!("hashing task failed: {err}"))?;

        Ok(result?)
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use super::*;

    #[tokio::test]
    async fn cancelled_caller_keeps_permit_until_work_finishes() {
        let hasher = Hasher::new(1);
        let (release, blocked) = mpsc::channel::<()>();

        let work = hasher.run(move || {
            blocked.recv().ok();
            Ok(())
        });
        let cancelled = tokio::time::timeout(Duration::from_millis(50), work).await;
        assert!(cancelled.is_err());

        assert_eq!(
            hasher.permits.available_permits(),
            0,
            "permit released while work still runs"
        );

        release.send(()).unwrap();
        let reacquired =
            tokio::time::timeout(Duration::from_secs(5), hasher.permits.acquire()).await;
        assert!(reacquired.is_ok(), "permit never came back");
    }
}
