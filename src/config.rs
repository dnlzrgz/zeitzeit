use std::net::SocketAddr;

use anyhow::{Result, anyhow, ensure};
use config::ConfigError;
use serde::Deserialize;

const MAX_SESSION_TTL_HOURS: u64 = 24 * 90;
const MAX_REQUEST_TIMEOUT_SECS: u64 = 60;
const MAX_BODY_BYTES_LIMIT: usize = 1024 * 1024; // 1 MiB

const MAX_DB_CONNECTIONS: u32 = 100;
const MAX_DB_TIMEOUT_SECS: u64 = 300;

/// Each concurrent hash holds one core and ~19 MiB (argon2's default m_cost),
/// so this caps hashing memory at roughly 1.2 GiB.
const MAX_HASH_CONCURRENCY: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

#[derive(Clone)]
pub struct RateLimit {
    pub interval_secs: u64,
    pub burst_size: u32,
}

impl RateLimit {
    fn validated(self, name: &str) -> Result<Self> {
        ensure!(self.interval_secs > 0, "{name}: interval_secs must be > 0");
        ensure!(self.burst_size > 0, "{name}: burst_size must be > 0");
        Ok(self)
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct LoginRateLimit {
    interval_secs: u64,
    burst_size: u32,
}

impl Default for LoginRateLimit {
    fn default() -> Self {
        Self {
            interval_secs: 10,
            burst_size: 5,
        }
    }
}

impl From<LoginRateLimit> for RateLimit {
    fn from(r: LoginRateLimit) -> Self {
        Self {
            interval_secs: r.interval_secs,
            burst_size: r.burst_size,
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct RegisterRateLimit {
    interval_secs: u64,
    burst_size: u32,
}

impl Default for RegisterRateLimit {
    fn default() -> Self {
        Self {
            interval_secs: 60,
            burst_size: 3,
        }
    }
}

impl From<RegisterRateLimit> for RateLimit {
    fn from(r: RegisterRateLimit) -> Self {
        Self {
            interval_secs: r.interval_secs,
            burst_size: r.burst_size,
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct RawDb {
    max_connections: u32,
    min_connections: u32,
    acquire_timeout_secs: u64,
    statement_timeout_secs: u64,
    lock_timeout_secs: u64,
    idle_in_transaction_timeout_secs: u64,
}

impl Default for RawDb {
    fn default() -> Self {
        Self {
            max_connections: 10,
            min_connections: 2,
            acquire_timeout_secs: 2,
            statement_timeout_secs: 10,
            lock_timeout_secs: 5,
            idle_in_transaction_timeout_secs: 30,
        }
    }
}

#[derive(Deserialize)]
struct RawConfig {
    database_url: String,
    #[serde(default = "default_bind_addr")]
    bind_addr: SocketAddr,
    #[serde(default = "default_session_ttl_hours")]
    session_ttl_hours: u64,
    #[serde(default = "default_request_timeout_secs")]
    request_timeout_secs: u64,
    #[serde(default = "default_max_body_bytes")]
    max_body_bytes: usize,
    #[serde(default)]
    login: LoginRateLimit,
    #[serde(default)]
    register: RegisterRateLimit,
    #[serde(default)]
    db: RawDb,
    #[serde(default = "default_hash_concurrency")]
    hash_concurrency: usize,
    #[serde(default)]
    log_format: LogFormat,
    #[serde(default = "default_registration_open")]
    registration_open: bool,
}

fn default_bind_addr() -> SocketAddr {
    ([127, 0, 0, 1], 8080).into()
}

fn default_session_ttl_hours() -> u64 {
    720
}

fn default_request_timeout_secs() -> u64 {
    15
}

fn default_max_body_bytes() -> usize {
    64 * 1024
}

fn default_registration_open() -> bool {
    true
}

fn default_hash_concurrency() -> usize {
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(MAX_HASH_CONCURRENCY)
}

#[derive(Clone)]
pub struct DbConfig {
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout: std::time::Duration,
    pub statement_timeout: std::time::Duration,
    pub lock_timeout: std::time::Duration,
    pub idle_in_transaction_timeout: std::time::Duration,
}

impl TryFrom<RawDb> for DbConfig {
    type Error = anyhow::Error;

    fn try_from(raw: RawDb) -> Result<Self, Self::Error> {
        ensure!(
            (1..=MAX_DB_CONNECTIONS).contains(&raw.max_connections),
            "db.max_connections must be between 1 and {MAX_DB_CONNECTIONS}",
        );
        ensure!(
            raw.min_connections <= raw.max_connections,
            "db.min_connections must be <= db.max_connections",
        );
        // 0 disables these timeouts in Postgres, so require at least 1.
        for (name, secs) in [
            ("acquire_timeout_secs", raw.acquire_timeout_secs),
            ("statement_timeout_secs", raw.statement_timeout_secs),
            ("lock_timeout_secs", raw.lock_timeout_secs),
            (
                "idle_in_transaction_timeout_secs",
                raw.idle_in_transaction_timeout_secs,
            ),
        ] {
            ensure!(
                (1..=MAX_DB_TIMEOUT_SECS).contains(&secs),
                "db.{name} must be between 1 and {MAX_DB_TIMEOUT_SECS}",
            );
        }

        let secs = std::time::Duration::from_secs;
        Ok(Self {
            max_connections: raw.max_connections,
            min_connections: raw.min_connections,
            acquire_timeout: secs(raw.acquire_timeout_secs),
            statement_timeout: secs(raw.statement_timeout_secs),
            lock_timeout: secs(raw.lock_timeout_secs),
            idle_in_transaction_timeout: secs(raw.idle_in_transaction_timeout_secs),
        })
    }
}

#[derive(Clone, Deserialize)]
#[serde(try_from = "RawConfig")]
pub struct Config {
    pub database_url: String,
    pub bind_addr: SocketAddr,
    pub session_ttl: chrono::TimeDelta,
    pub request_timeout: std::time::Duration,
    pub max_body_bytes: usize,
    pub login: RateLimit,
    pub register: RateLimit,
    pub db: DbConfig,
    pub hash_concurrency: usize,
    pub log_format: LogFormat,
    /// Whether `POST /auth/register` creates users. When `false`, it answers 403.
    pub registration_open: bool,
}

impl TryFrom<RawConfig> for Config {
    type Error = anyhow::Error;

    fn try_from(raw: RawConfig) -> Result<Self, Self::Error> {
        ensure!(
            (1..=MAX_BODY_BYTES_LIMIT).contains(&raw.max_body_bytes),
            "max_body_bytes must be between 1 and {MAX_BODY_BYTES_LIMIT}",
        );
        ensure!(
            (1..=MAX_SESSION_TTL_HOURS).contains(&raw.session_ttl_hours),
            "session_ttl_hours must be between 1 and {MAX_SESSION_TTL_HOURS}",
        );
        ensure!(
            (1..=MAX_REQUEST_TIMEOUT_SECS).contains(&raw.request_timeout_secs),
            "request_timeout_secs must be between 1 and {MAX_REQUEST_TIMEOUT_SECS}",
        );
        ensure!(
            (1..=MAX_HASH_CONCURRENCY).contains(&raw.hash_concurrency),
            "hash_concurrency must be between 1 and {MAX_HASH_CONCURRENCY}",
        );

        let login = RateLimit::from(raw.login).validated("login")?;
        let register = RateLimit::from(raw.register).validated("register")?;

        let session_ttl = i64::try_from(raw.session_ttl_hours)
            .ok()
            .and_then(chrono::TimeDelta::try_hours)
            .ok_or_else(|| anyhow!("session_ttl_hours is out of range"))?;

        Ok(Self {
            database_url: raw.database_url,
            bind_addr: raw.bind_addr,
            session_ttl,
            request_timeout: std::time::Duration::from_secs(raw.request_timeout_secs),
            max_body_bytes: raw.max_body_bytes,
            login,
            register,
            db: DbConfig::try_from(raw.db)?,
            hash_concurrency: raw.hash_concurrency,
            log_format: raw.log_format,
            registration_open: raw.registration_open,
        })
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::build(None, std::env::var("DATABASE_URL").ok())
    }

    pub fn from_vars<'a>(vars: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Self> {
        let vars: config::Map<String, String> = vars
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let database_url = vars.get("DATABASE_URL").cloned();

        Self::build(Some(vars), database_url)
    }

    fn build(
        vars: Option<config::Map<String, String>>,
        database_url: Option<String>,
    ) -> Result<Self> {
        config::Config::builder()
            .add_source(
                config::Environment::with_prefix("ZZ")
                    .prefix_separator("_")
                    .separator("__")
                    .source(vars),
            )
            .set_override_option("database_url", database_url)
            .and_then(|builder| builder.build())
            .and_then(|config| config.try_deserialize::<Self>())
            .map_err(|err| anyhow!("invalid configuration: {}", safe_reason(&err)))
    }
}

fn safe_reason(err: &ConfigError) -> String {
    match err {
        ConfigError::Type { key, expected, .. } => format!(
            "invalid value for `{}`, expected {expected}",
            key.as_deref().unwrap_or("an environment variable")
        ),
        ConfigError::NotFound(key) => format!("missing `{key}`"),
        ConfigError::Message(msg) => msg.clone(),
        ConfigError::At { error, .. } => safe_reason(error),
        _ => "check the environment variables".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log_format(value: Option<&str>) -> Result<LogFormat> {
        let mut vars = vec![("DATABASE_URL", "")];
        if let Some(value) = value {
            vars.push(("ZZ_LOG_FORMAT", value));
        }
        Config::from_vars(vars).map(|config| config.log_format)
    }

    #[test]
    fn log_format_defaults_to_text() {
        assert_eq!(log_format(None).unwrap(), LogFormat::Text);
    }

    #[test]
    fn log_format_is_read_from_zz_log_format() {
        assert_eq!(log_format(Some("json")).unwrap(), LogFormat::Json);
    }

    #[test]
    fn unknown_log_format_is_a_config_error() {
        let err = log_format(Some("yaml")).unwrap_err().to_string();
        assert!(err.starts_with("invalid configuration:"), "{err}");
    }

    fn registration_open(value: Option<&str>) -> Result<bool> {
        let mut vars = vec![("DATABASE_URL", "")];
        if let Some(value) = value {
            vars.push(("ZZ_REGISTRATION_OPEN", value));
        }
        Config::from_vars(vars).map(|config| config.registration_open)
    }

    #[test]
    fn registration_is_open_by_default() {
        assert!(registration_open(None).unwrap());
    }

    #[test]
    fn registration_open_is_read_from_zz_registration_open() {
        assert!(!registration_open(Some("false")).unwrap());
        assert!(registration_open(Some("true")).unwrap());
    }

    #[test]
    fn invalid_registration_open_is_a_config_error() {
        let err = registration_open(Some("maybe")).unwrap_err().to_string();
        assert!(err.starts_with("invalid configuration:"), "{err}");
    }
}
