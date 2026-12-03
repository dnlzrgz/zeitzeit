mod common;

use axum::http::StatusCode;
use sqlx::PgPool;

use common::{ME, PASSWORD, json_body, login, seed_user, test_app};

#[sqlx::test]
async fn me_returns_the_current_user_without_secrets(pool: PgPool) {
    let app = test_app(pool.clone());
    let id = seed_user(&pool, "ada@example.com", PASSWORD).await;
    let token = login(&app, "ada@example.com", PASSWORD).await;

    let res = app.get(ME).bearer(&token).send().await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;

    let mut keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "created_at",
            "display_name",
            "email",
            "id",
            "timezone",
            "week_start"
        ],
        "exactly these fields, so no password_hash"
    );
    assert_eq!(body["id"], id.to_string());
    assert_eq!(body["email"], "ada@example.com");
    assert_eq!(body["display_name"], "ada");
    assert_eq!(body["timezone"], "UTC");
    assert_eq!(body["week_start"], 1);
}
