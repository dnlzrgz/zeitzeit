mod common;

use axum::http::StatusCode;
use sqlx::PgPool;

use common::{LOGOUT, PASSWORD, assert_problem, login, seed_user, test_app};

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
