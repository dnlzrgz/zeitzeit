mod common;

use std::time::Duration;

use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use sqlx::PgPool;

use common::{
    CHANGE_EMAIL, LOGIN, ME, PASSWORD, TestClient, assert_problem, fixture_hash, json_body, login,
    seed_user, test_app,
};

async fn change(app: &TestClient, token: &str, body: Value) -> Response {
    app.post(CHANGE_EMAIL)
        .bearer(token)
        .json(&body)
        .send()
        .await
}

async fn login_status(app: &TestClient, email: &str) -> StatusCode {
    app.post(LOGIN)
        .json(&json!({ "email": email, "password": PASSWORD }))
        .send()
        .await
        .status()
}

async fn stored_email(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT email FROM users WHERE display_name = 'ada'")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn changed_email_is_normalized_and_used_for_login_while_sessions_stay_valid(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let current = login(&app, "ada@example.com", PASSWORD).await;
    let other = login(&app, "ada@example.com", PASSWORD).await;

    let res = change(
        &app,
        &current,
        json!({ "current_password": PASSWORD, "new_email": "  Ada@Example.ORG " }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await["email"], "ada@example.org");

    assert_eq!(login_status(&app, "ada@example.org").await, StatusCode::OK);
    assert_eq!(
        login_status(&app, "ada@example.com").await,
        StatusCode::UNAUTHORIZED
    );
    let res = app.get(ME).bearer(&other).send().await;
    assert_eq!(res.status(), StatusCode::OK, "other sessions stay valid");
}

#[sqlx::test]
async fn changing_to_the_current_email_is_accepted_and_changes_nothing(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;
    let before: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT updated_at FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();

    let res = change(
        &app,
        &token,
        json!({ "current_password": PASSWORD, "new_email": "ADA@example.com" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await["email"], "ada@example.com");

    let after: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT updated_at FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(after, before);
}

#[sqlx::test]
async fn wrong_current_password_is_forbidden_even_for_a_taken_email(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    seed_user(&pool, "bob@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;

    // A taken email must not answer 409 before the password is checked.
    let cases = [
        (
            "wrong password",
            "not the password".to_owned(),
            "new@example.com",
        ),
        (
            "password over the limit",
            "a".repeat(129),
            "new@example.com",
        ),
        (
            "wrong password, taken email",
            "not the password".to_owned(),
            "bob@example.com",
        ),
    ];
    for (case, password, email) in cases {
        let res = change(
            &app,
            &token,
            json!({ "current_password": password, "new_email": email }),
        )
        .await;
        let body = assert_problem(res, StatusCode::FORBIDDEN, case).await;
        assert_eq!(body["detail"], "current password is incorrect", "{case}");
        assert_eq!(body["code"], "wrong_current_password", "{case}");
    }

    assert_eq!(stored_email(&pool).await, "ada@example.com");
}

#[sqlx::test]
async fn another_users_email_is_a_conflict_even_with_different_case(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    seed_user(&pool, "bob@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;

    let res = change(
        &app,
        &token,
        json!({ "current_password": PASSWORD, "new_email": "BOB@example.com" }),
    )
    .await;
    let body = assert_problem(res, StatusCode::CONFLICT, "taken email").await;
    assert_eq!(body["detail"], "email is already registered");
    assert_eq!(body["code"], "email_taken");

    assert_eq!(stored_email(&pool).await, "ada@example.com");
}

#[sqlx::test]
async fn invalid_requests_are_rejected_and_change_nothing(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;

    // 255 characters with valid label lengths, so only the length is wrong.
    let too_long = format!("a@{}.com", vec!["b".repeat(49); 5].join("."));
    assert_eq!(too_long.len(), 255);
    let cases = [
        ("missing email", json!({ "current_password": PASSWORD })),
        (
            "missing password",
            json!({ "new_email": "new@example.com" }),
        ),
        (
            "invalid email",
            json!({ "current_password": PASSWORD, "new_email": "not-an-email" }),
        ),
        (
            "email too long",
            json!({ "current_password": PASSWORD, "new_email": too_long }),
        ),
        (
            "NUL in email",
            json!({ "current_password": PASSWORD, "new_email": "a\u{0}@example.com" }),
        ),
        (
            "unknown field",
            json!({ "current_password": PASSWORD, "new_email": "new@example.com", "x": 1 }),
        ),
    ];
    for (case, body) in cases {
        let res = change(&app, &token, body).await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, case).await;
    }

    assert_eq!(stored_email(&pool).await, "ada@example.com");
}

#[sqlx::test]
async fn an_email_change_that_verified_the_old_password_fails_after_a_password_change(
    pool: PgPool,
) {
    let app = test_app(pool.clone());
    let user_id = seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;

    // Stands in for a password change that has updated the row but not
    // committed yet.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
        .bind(user_id)
        .bind(fixture_hash("a brand new passphrase"))
        .execute(&mut *tx)
        .await
        .unwrap();

    // It reads the old hash, verifies it and then waits for the row lock.
    let request = tokio::spawn(async move {
        change(
            &app,
            &token,
            json!({ "current_password": PASSWORD, "new_email": "new@example.com" }),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                 SELECT FROM pg_locks l JOIN pg_stat_activity a USING (pid)
                  WHERE NOT l.granted AND a.datname = current_database())",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
        {
            assert!(
                !request.is_finished(),
                "the request finished without waiting on the row lock"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the request waits on the row lock");
    tx.commit().await.unwrap();

    let res = request.await.unwrap();
    let body = assert_problem(res, StatusCode::FORBIDDEN, "racing email change").await;
    assert_eq!(body["detail"], "current password is incorrect");
    assert_eq!(body["code"], "wrong_current_password");
    assert_eq!(stored_email(&pool).await, "ada@example.com");
}
