mod common;

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use common::{
    CHANGE_PASSWORD, LOGIN, ME, PASSWORD, TestClient, assert_problem, fixture_hash, login,
    seed_user, test_app,
};

const NEW_PASSWORD: &str = "a brand new passphrase";

async fn change(app: &TestClient, token: &str, body: Value) -> axum::response::Response {
    app.post(CHANGE_PASSWORD)
        .bearer(token)
        .json(&body)
        .send()
        .await
}

async fn login_status(app: &TestClient, email: &str, password: &str) -> StatusCode {
    app.post(LOGIN)
        .json(&json!({ "email": email, "password": password }))
        .send()
        .await
        .status()
}

async fn me_status(app: &TestClient, token: &str) -> StatusCode {
    app.get(ME).bearer(token).send().await.status()
}

#[sqlx::test]
async fn changing_the_password_revokes_other_sessions_and_keeps_the_current_one(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let current = login(&app, "ada@example.com", PASSWORD).await;
    let other = login(&app, "ada@example.com", PASSWORD).await;
    seed_user(&pool, "bob@example.com", PASSWORD).await;
    let bobs = login(&app, "bob@example.com", PASSWORD).await;

    let res = change(
        &app,
        &current,
        json!({ "current_password": PASSWORD, "new_password": NEW_PASSWORD }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(res.headers()["cache-control"], "no-store");

    assert_eq!(me_status(&app, &current).await, StatusCode::OK);
    assert_eq!(me_status(&app, &other).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        me_status(&app, &bobs).await,
        StatusCode::OK,
        "another user's session is untouched"
    );

    assert_eq!(
        login_status(&app, "ada@example.com", PASSWORD).await,
        StatusCode::UNAUTHORIZED
    );
    let fresh = login(&app, "ada@example.com", NEW_PASSWORD).await;
    assert_eq!(me_status(&app, &fresh).await, StatusCode::OK);
    assert_eq!(
        login_status(&app, "bob@example.com", PASSWORD).await,
        StatusCode::OK,
        "another user's password is untouched"
    );
}

#[sqlx::test]
async fn changing_to_the_same_password_still_revokes_other_sessions(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let current = login(&app, "ada@example.com", PASSWORD).await;
    let other = login(&app, "ada@example.com", PASSWORD).await;

    let res = change(
        &app,
        &current,
        json!({ "current_password": PASSWORD, "new_password": PASSWORD }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    assert_eq!(me_status(&app, &current).await, StatusCode::OK);
    assert_eq!(me_status(&app, &other).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        login_status(&app, "ada@example.com", PASSWORD).await,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn changing_the_password_revokes_api_tokens_too(pool: PgPool) {
    let app = test_app(pool.clone());
    let user_id = seed_user(&pool, "ada@example.com", PASSWORD).await;
    let current = login(&app, "ada@example.com", PASSWORD).await;
    sqlx::query(
        "INSERT INTO auth_tokens (user_id, kind, name, token_hash)
         VALUES ($1, 'api', 'agent', $2)",
    )
    .bind(user_id)
    .bind(zeitzeit::auth::tokens::token_hash("api-token").as_slice())
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(me_status(&app, "api-token").await, StatusCode::OK);

    let res = change(
        &app,
        &current,
        json!({ "current_password": PASSWORD, "new_password": NEW_PASSWORD }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    assert_eq!(me_status(&app, "api-token").await, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn wrong_current_password_is_forbidden_and_changes_nothing(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let current = login(&app, "ada@example.com", PASSWORD).await;
    let other = login(&app, "ada@example.com", PASSWORD).await;

    let res = change(
        &app,
        &current,
        json!({ "current_password": "not my password", "new_password": NEW_PASSWORD }),
    )
    .await;
    assert_problem(res, StatusCode::FORBIDDEN, "wrong current password").await;

    assert_eq!(me_status(&app, &current).await, StatusCode::OK);
    assert_eq!(me_status(&app, &other).await, StatusCode::OK);
    assert_eq!(
        login_status(&app, "ada@example.com", PASSWORD).await,
        StatusCode::OK
    );
    assert_eq!(
        login_status(&app, "ada@example.com", NEW_PASSWORD).await,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test]
async fn current_password_over_the_limit_is_forbidden(pool: PgPool) {
    let app = test_app(pool.clone());
    let too_long = "a".repeat(129);
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;

    let res = change(
        &app,
        &token,
        json!({ "current_password": too_long, "new_password": NEW_PASSWORD }),
    )
    .await;
    assert_problem(res, StatusCode::FORBIDDEN, "current password too long").await;
}

#[sqlx::test]
async fn new_password_length_is_validated_like_register(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;
    let other = login(&app, "ada@example.com", PASSWORD).await;

    for (case, new_password) in [
        ("too short", "a".repeat(9)),
        ("empty", String::new()),
        ("too long", "a".repeat(129)),
    ] {
        let res = change(
            &app,
            &token,
            json!({ "current_password": PASSWORD, "new_password": new_password }),
        )
        .await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, case).await;
    }
    assert_eq!(me_status(&app, &other).await, StatusCode::OK);
    assert_eq!(
        login_status(&app, "ada@example.com", PASSWORD).await,
        StatusCode::OK
    );

    for (case, new_password) in [
        ("minimum length", "a".repeat(10)),
        ("maximum length", "a".repeat(128)),
        ("multibyte characters", "é".repeat(10)),
    ] {
        let res = change(
            &app,
            &token,
            json!({ "current_password": PASSWORD, "new_password": new_password }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::NO_CONTENT, "{case}");
        let res = change(
            &app,
            &token,
            json!({ "current_password": new_password, "new_password": PASSWORD }),
        )
        .await;
        assert_eq!(
            res.status(),
            StatusCode::NO_CONTENT,
            "{case}, changing back"
        );
    }
}

#[sqlx::test]
async fn unknown_missing_and_mistyped_fields_are_unprocessable(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;

    let cases = [
        (
            "unknown field",
            json!({ "current_password": PASSWORD, "new_password": NEW_PASSWORD, "email": "x@example.com" }),
        ),
        (
            "missing current password",
            json!({ "new_password": NEW_PASSWORD }),
        ),
        (
            "missing new password",
            json!({ "current_password": PASSWORD }),
        ),
        (
            "number instead of string",
            json!({ "current_password": PASSWORD, "new_password": 1234567890 }),
        ),
    ];
    for (case, body) in cases {
        let res = change(&app, &token, body).await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, case).await;
    }
    assert_eq!(
        login_status(&app, "ada@example.com", PASSWORD).await,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn malformed_json_is_a_bad_request(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;

    let res = app
        .post(CHANGE_PASSWORD)
        .bearer(&token)
        .raw("application/json", "{".to_owned())
        .send()
        .await;
    assert_problem(res, StatusCode::BAD_REQUEST, "malformed JSON").await;
}

#[sqlx::test]
async fn a_login_that_verified_the_old_password_cannot_store_a_session_after_the_change(
    pool: PgPool,
) {
    let app = test_app(pool.clone());
    let user_id = seed_user(&pool, "ada@example.com", PASSWORD).await;

    // Stands in for a password change that has updated the row but not
    // committed yet.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
        .bind(user_id)
        .bind(fixture_hash(NEW_PASSWORD))
        .execute(&mut *tx)
        .await
        .unwrap();

    // It reads the old hash, verifies it and then waits for the row lock.
    let racing_login = tokio::spawn(async move {
        app.post(LOGIN)
            .json(&json!({ "email": "ada@example.com", "password": PASSWORD }))
            .send()
            .await
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    tx.commit().await.unwrap();

    let res = racing_login.await.unwrap();
    let body = assert_problem(res, StatusCode::UNAUTHORIZED, "racing login").await;
    assert!(body.get("token").is_none());
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM auth_tokens")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
}
