use std::{net::SocketAddr, sync::Arc};

use anyhow::Result;
use tokio::{net::TcpListener, signal};
use tracing_subscriber::EnvFilter;

use zeitzeit::{
    auth::{self, password},
    config::{Config, LogFormat},
    db,
    router::build_router,
    state::AppState,
};

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let config = Arc::new(Config::from_env()?);
    init_tracing(config.log_format);
    // A misspelled variable is ignored and leaves registration open, so log
    // the value in effect.
    tracing::info!(
        registration_open = config.registration_open,
        "config loaded"
    );

    let listener = TcpListener::bind(&config.bind_addr).await?;
    let pool = db::connect(&config).await?;
    db::migrate(&pool).await?;

    auth::password::warm_up();
    let token_cleanup = auth::cleanup::spawn(pool.clone());

    let state = AppState {
        pool: pool.clone(),
        hasher: password::Hasher::new(config.hash_concurrency),
        config,
    };
    axum::serve(
        listener,
        build_router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    token_cleanup.abort();
    pool.close().await;

    Ok(())
}

fn init_tracing(format: LogFormat) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    match format {
        LogFormat::Text => builder.init(),
        LogFormat::Json => builder
            .json()
            .with_ansi(false)
            .with_current_span(true)
            .with_span_list(false)
            .init(),
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install ctrl+c handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    tracing::info!("shutdown signal received");
}
