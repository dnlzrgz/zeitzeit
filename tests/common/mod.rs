#![allow(dead_code)]

use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderName, Method, Request, StatusCode, header, request::Builder},
    response::Response,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use zeitzeit::{auth, config::Config, router::build_router, state::AppState};

pub const REGISTER: &str = "/api/v1/auth/register";
pub const LOGIN: &str = "/api/v1/auth/login";
pub const LOGOUT: &str = "/api/v1/auth/logout";
pub const CHANGE_PASSWORD: &str = "/api/v1/auth/password";
pub const CHANGE_EMAIL: &str = "/api/v1/auth/email";
pub const API_TOKENS: &str = "/api/v1/auth/tokens";
pub const ME: &str = "/api/v1/users/me";
pub const PROJECTS: &str = "/api/v1/projects";
pub const TAGS: &str = "/api/v1/tags";
pub const TIME_ENTRIES: &str = "/api/v1/time-entries";

pub const PASSWORD: &str = "correct horse battery";

pub fn test_app(pool: PgPool) -> TestClient {
    test_app_with(pool, [])
}

/// Like `test_app`, with extra `ZZ_*` variables for the config.
pub fn test_app_with<'a>(
    pool: PgPool,
    vars: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> TestClient {
    let vars = [("DATABASE_URL", "")].into_iter().chain(vars);
    let config = Config::from_vars(vars).expect("test config is valid");

    TestClient {
        app: build_router(AppState {
            pool,
            hasher: auth::password::Hasher::new(config.hash_concurrency),
            config: Arc::new(config),
        }),
    }
}

#[derive(Clone)]
pub struct TestClient {
    app: Router,
}

impl TestClient {
    pub fn get(&self, uri: &str) -> TestRequest {
        self.request(Method::GET, uri)
    }

    pub fn post(&self, uri: &str) -> TestRequest {
        self.request(Method::POST, uri)
    }

    pub fn put(&self, uri: &str) -> TestRequest {
        self.request(Method::PUT, uri)
    }

    pub fn patch(&self, uri: &str) -> TestRequest {
        self.request(Method::PATCH, uri)
    }

    pub fn delete(&self, uri: &str) -> TestRequest {
        self.request(Method::DELETE, uri)
    }

    fn request(&self, method: Method, uri: &str) -> TestRequest {
        TestRequest {
            app: self.app.clone(),
            // A new client IP per request, so the rate limiter never triggers.
            builder: Request::builder()
                .method(method)
                .uri(uri)
                .extension(next_client()),
            body: Body::empty(),
        }
    }
}

pub struct TestRequest {
    app: Router,
    builder: Builder,
    body: Body,
}

impl TestRequest {
    pub fn header(self, name: HeaderName, value: &str) -> Self {
        Self {
            builder: self.builder.header(name, value),
            ..self
        }
    }

    pub fn bearer(self, token: &str) -> Self {
        self.header(header::AUTHORIZATION, &format!("Bearer {token}"))
    }

    pub fn json(self, body: &Value) -> Self {
        self.raw("application/json", body.to_string())
    }

    pub fn raw(self, content_type: &str, body: String) -> Self {
        Self {
            builder: self.builder.header(header::CONTENT_TYPE, content_type),
            body: Body::from(body),
            ..self
        }
    }

    pub async fn send(self) -> Response {
        self.app
            .oneshot(self.builder.body(self.body).unwrap())
            .await
            .unwrap()
    }
}

pub async fn seed_user(pool: &PgPool, email: &str, password: &str) -> uuid::Uuid {
    let display_name = email.split('@').next().unwrap_or(email);
    sqlx::query_scalar(
        "INSERT INTO users (email, display_name, password_hash)
        VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(email)
    .bind(display_name)
    .bind(fixture_hash(password))
    .fetch_one(pool)
    .await
    .unwrap()
}

pub fn fixture_hash(password: &str) -> String {
    let params = Params::new(
        Params::MIN_M_COST,
        Params::MIN_T_COST,
        Params::MIN_P_COST,
        None,
    )
    .expect("minimum params are valid");

    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_with_salt(password.as_bytes(), b"fixture-salt")
        .expect("hashing a fixture cannot fail")
        .to_string()
}

/// Logs in through the real endpoint and returns the session token.
pub async fn login(app: &TestClient, email: &str, password: &str) -> String {
    let res = app
        .post(LOGIN)
        .json(&json!({ "email": email, "password": password }))
        .send()
        .await;

    assert_eq!(res.status(), StatusCode::OK);
    json_body(res).await["token"].as_str().unwrap().to_owned()
}

/// Seeds a user and returns a session token.
pub async fn token_for(app: &TestClient, pool: &PgPool, email: &str) -> String {
    seed_user(pool, email, PASSWORD).await;
    login(app, email, PASSWORD).await
}

/// Creates an API token with a session token and returns the response body.
pub async fn create_api_token(app: &TestClient, session: &str, name: &str) -> Value {
    let res = app
        .post(API_TOKENS)
        .bearer(session)
        .json(&json!({ "name": name }))
        .send()
        .await;

    assert_eq!(
        res.status(),
        StatusCode::CREATED,
        "creating API token {name}"
    );
    json_body(res).await
}

pub async fn json_body(res: Response) -> Value {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

/// Asserts the response is an RFC 9457 problem document with a code and a
/// non-empty detail.
pub async fn assert_problem(res: Response, expected: StatusCode, context: &str) -> Value {
    assert_eq!(res.status(), expected, "{context}: wrong status");
    assert_eq!(
        res.headers()[header::CONTENT_TYPE],
        "application/problem+json",
        "{context}: wrong content type"
    );

    let body = json_body(res).await;
    assert!(
        body["code"].as_str().is_some_and(|code| !code.is_empty()),
        "{context}: missing code in {body}"
    );
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|detail| !detail.is_empty()),
        "{context}: missing detail in {body}"
    );

    body
}

fn next_client() -> ConnectInfo<SocketAddr> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    ConnectInfo(SocketAddr::from((
        Ipv4Addr::new(127, 0, 0, (n % 254 + 1) as u8),
        0,
    )))
}
