use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, State},
    http::{Request, StatusCode, header},
    routing::get,
};
use tower_http::{
    catch_panic::CatchPanicLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    timeout::TimeoutLayer,
    trace::{DefaultOnResponse, TraceLayer},
};
use tracing::Level;
use utoipa::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};
use utoipa_scalar::{Scalar, Servable};

use crate::{
    auth, error::AppError, openapi::ApiDoc, projects, state::AppState, tags, time_entries, users,
};

pub fn build_router(state: AppState) -> Router {
    let trace = TraceLayer::new_for_http()
        .make_span_with(|request: &Request<Body>| {
            let request_id = request
                .headers()
                .get("x-request-id")
                .and_then(|val| val.to_str().ok())
                .unwrap_or("-");

            tracing::info_span!(
                "http.request",
                method = %request.method(),
                uri = %request.uri(),
                request_id = %request_id,
            )
        })
        .on_response(DefaultOnResponse::new().level(Level::INFO))
        .on_failure(());

    let (api_router, api) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(healthz))
        .routes(routes!(readyz))
        .nest("/api/v1/auth", auth::routes(&state.config))
        .nest("/api/v1/users", users::routes())
        .nest(projects::PATH, projects::routes())
        .nest(tags::PATH, tags::routes())
        .nest(time_entries::PATH, time_entries::routes())
        .split_for_parts();
    let spec = Bytes::from(api.to_json().expect("OpenAPI spec serializes"));

    Router::new()
        .route(
            "/api/v1/openapi.json",
            get(move || {
                let spec = spec.clone();
                async move { ([(header::CONTENT_TYPE, "application/json")], spec) }
            }),
        )
        .merge(Scalar::with_url("/api/v1/docs", api).title("ZeitZeit API"))
        .merge(api_router)
        .fallback(|| async { AppError::NotFound { resource: "route" } })
        .method_not_allowed_fallback(|| async { AppError::MethodNotAllowed })
        .layer(DefaultBodyLimit::max(state.config.max_body_bytes))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            state.config.request_timeout,
        ))
        .layer(CatchPanicLayer::new())
        .layer(trace)
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .with_state(state)
}

/// Liveness probe. Doesn't touch the database.
#[utoipa::path(
    get,
    path = "/healthz",
    operation_id = "check_health",
    tag = "health",
    responses(
        (status = OK, description = "The process is running", body = String,
            content_type = "text/plain", example = "ok"),
    ),
)]
async fn healthz() -> &'static str {
    "ok"
}

/// Readiness probe. Checks the database.
#[utoipa::path(
    get,
    path = "/readyz",
    operation_id = "check_readiness",
    tag = "health",
    responses(
        (status = OK, description = "Ready to serve requests", body = String,
            content_type = "text/plain", example = "ok"),
        (status = SERVICE_UNAVAILABLE, description = "The database is not reachable",
            body = String, content_type = "text/plain", example = "database not available"),
    ),
)]
async fn readyz(State(state): State<AppState>) -> (StatusCode, &'static str) {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => (StatusCode::OK, "ok"),
        Err(err) => {
            tracing::error!(error = %err, "database check failed");
            (StatusCode::SERVICE_UNAVAILABLE, "database not available")
        }
    }
}
