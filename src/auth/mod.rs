use std::{sync::Arc, time::Duration};

use anyhow::anyhow;
use axum::{
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use tower_governor::{GovernorError, GovernorLayer, governor::GovernorConfigBuilder};
use tower_http::set_header::SetResponseHeaderLayer;
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};
use uuid::Uuid;

use crate::{config::Config, error::AppError, name::Name, state::AppState};

pub mod cleanup;
pub mod extractor;
mod handlers;
pub mod password;
mod repo;
pub mod tokens;

pub type TokenName = Name<100>;

/// An API token row, without its hash.
#[derive(sqlx::FromRow)]
pub struct ApiToken {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

pub fn routes(config: &Config) -> OpenApiRouter<AppState> {
    let login_limit = GovernorConfigBuilder::default()
        .const_per_second(config.login.interval_secs)
        .const_burst_size(config.login.burst_size)
        .finish()
        .expect("login rate limit config is valid");

    let register_limit = GovernorConfigBuilder::default()
        .const_per_second(config.register.interval_secs)
        .const_burst_size(config.register.burst_size)
        .finish()
        .expect("register rate limit config is valid");

    // Shared by every route that checks the current password, so they have
    // one guessing budget per IP.
    let password_limit = Arc::new(
        GovernorConfigBuilder::default()
            .const_per_second(config.login.interval_secs)
            .const_burst_size(config.login.burst_size)
            .finish()
            .expect("login rate limit config is valid"),
    );
    let email_limit = Arc::clone(&password_limit);

    let login_limiter = login_limit.limiter().clone();
    let password_limiter = password_limit.limiter().clone();
    let register_limiter = register_limit.limiter().clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            login_limiter.retain_recent();
            password_limiter.retain_recent();
            register_limiter.retain_recent();
        }
    });

    OpenApiRouter::new()
        .routes(routes!(handlers::register).map(|route| {
            route.route_layer(GovernorLayer::new(register_limit).error_handler(rate_limited))
        }))
        .routes(routes!(handlers::login).map(|route| {
            route.route_layer(GovernorLayer::new(login_limit).error_handler(rate_limited))
        }))
        .routes(routes!(handlers::logout))
        .routes(routes!(handlers::change_password).map(|route| {
            route.route_layer(GovernorLayer::new(password_limit).error_handler(rate_limited))
        }))
        .routes(routes!(handlers::change_email).map(|route| {
            route.route_layer(GovernorLayer::new(email_limit).error_handler(rate_limited))
        }))
        .routes(routes!(handlers::create_token, handlers::list_tokens))
        .routes(routes!(handlers::revoke_token))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
}

fn rate_limited(err: GovernorError) -> Response {
    match err {
        GovernorError::TooManyRequests { wait_time, .. } => {
            let mut resp = AppError::TooManyRequests.into_response();
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(wait_time.max(1))); // TODO: review later

            resp
        }
        other => AppError::Internal(anyhow!("rate limiter: {other}")).into_response(),
    }
}
