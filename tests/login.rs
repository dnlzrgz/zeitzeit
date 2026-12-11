mod common;

use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;
use sqlx::PgPool;

use zeitzeit::auth::tokens;

use crate::common::{LOGIN, ME, PASSWORD, assert_problem, json_body, seed_user, test_app};

#[sqlx::test]
async fn login_returns_token_and_stores_only_its_hash(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let body = json!({
        "email": "  ADA@Example.com ",
        "password": PASSWORD,
    });
    let res = app.post(LOGIN).json(&body).send().await;
    assert_eq!(res.status(), StatusCode::OK);

    let body = json_body(res).await;
    let token = body["token"].as_str().expect("token should be a string");

    let res = app.get(ME).bearer(token).send().await;
    assert_eq!(res.status(), StatusCode::OK, "the token authenticates");
    assert_eq!(json_body(res).await["email"], "ada@example.com");

    let stored: Vec<Vec<u8>> = sqlx::query_scalar("SELECT token_hash FROM auth_tokens")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(stored, [tokens::token_hash(token).to_vec()]);
}

#[sqlx::test]
async fn session_expires_one_ttl_after_it_was_created_on_the_database_clock(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let body = json!({ "email": "ada@example.com", "password": PASSWORD });
    let res = app.post(LOGIN).json(&body).send().await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;

    let (created_at, expires_at): (DateTime<Utc>, DateTime<Utc>) =
        sqlx::query_as("SELECT created_at, expires_at FROM auth_tokens")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(expires_at - created_at, TimeDelta::hours(720));
    assert_eq!(body["expires_at"], json!(expires_at));
}

#[sqlx::test]
async fn wrong_password_and_unknown_email_responses_are_the_same(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;

    let unknown_email = app
        .post(LOGIN)
        .json(&json!({"email": "nobody@example.com", "password": PASSWORD}))
        .send()
        .await;
    let wrong_password = app
        .post(LOGIN)
        .json(&json!({"email": "ada@example.com", "password": "wrongpassword123"}))
        .send()
        .await;

    let unknown_email_body =
        assert_problem(unknown_email, StatusCode::UNAUTHORIZED, "unknown email").await;
    let wrong_password_body =
        assert_problem(wrong_password, StatusCode::UNAUTHORIZED, "wrong password").await;

    assert_eq!(unknown_email_body, wrong_password_body);
}

#[sqlx::test]
async fn login_rejects_password_too_long(pool: PgPool) {
    let password = &"a".repeat(129);

    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", password).await;
    let body = json!({
        "email": "ada@example.com",
        "password": password,
    });
    let res = app.post(LOGIN).json(&body).send().await;
    assert_problem(res, StatusCode::UNAUTHORIZED, "password too long").await;
}

#[sqlx::test]
async fn nul_in_email_is_a_client_error_not_a_500(pool: PgPool) {
    let app = test_app(pool);
    let body = json!({
        "email": "ada\u{0}@example.com",
        "password": PASSWORD,
    });
    let res = app.post(LOGIN).json(&body).send().await;
    assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, "NUL in email").await;
}
