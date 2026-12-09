mod common;

use axum::http::StatusCode;
use sqlx::PgPool;

use common::{LOGOUT, ME, PASSWORD, assert_problem, create_api_token, login, seed_user, test_app};

#[sqlx::test]
async fn logout_revokes_token(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;

    let first = app.post(LOGOUT).bearer(&token).send().await;
    assert_eq!(first.status(), StatusCode::NO_CONTENT);

    let second = app.post(LOGOUT).bearer(&token).send().await;
    assert_problem(second, StatusCode::UNAUTHORIZED, "second logout").await;
}

#[sqlx::test]
async fn logout_only_revokes_the_session_it_was_called_with(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token_a = login(&app, "ada@example.com", PASSWORD).await;
    let token_b = login(&app, "ada@example.com", PASSWORD).await;

    let res = app.post(LOGOUT).bearer(&token_a).send().await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    // The other session is still valid.
    let res = app.post(LOGOUT).bearer(&token_b).send().await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn logout_with_an_api_token_revokes_only_that_token(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let session = login(&app, "ada@example.com", PASSWORD).await;
    let body = create_api_token(&app, &session, "agent").await;
    let api_token = body["token"].as_str().unwrap();

    let res = app.post(LOGOUT).bearer(api_token).send().await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    let res = app.get(ME).bearer(api_token).send().await;
    assert_problem(res, StatusCode::UNAUTHORIZED, "revoked API token").await;
    let res = app.get(ME).bearer(&session).send().await;
    assert_eq!(res.status(), StatusCode::OK, "the session is still valid");
}
