mod common;

use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use sqlx::PgPool;

use common::{
    ME, PASSWORD, TestClient, assert_problem, json_body, login, seed_user, test_app, token_for,
};

/// PATCHes the current user and returns the response as is.
async fn patch_me(app: &TestClient, token: &str, body: &Value) -> Response {
    app.patch(ME).bearer(token).json(body).send().await
}

/// GETs the current user and returns the body, asserting that it succeeded.
async fn get_me(app: &TestClient, token: &str) -> Value {
    let res = app.get(ME).bearer(token).send().await;
    assert_eq!(res.status(), StatusCode::OK);
    json_body(res).await
}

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

#[sqlx::test]
async fn update_changes_only_the_given_fields_of_the_current_user(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    let bob_before = get_me(&app, &bob).await;

    let res = patch_me(&app, &ada, &json!({ "display_name": "Ada Lovelace" })).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["display_name"], "Ada Lovelace");
    assert_eq!(body["timezone"], "UTC");
    assert_eq!(body["week_start"], 1);

    let res = patch_me(
        &app,
        &ada,
        &json!({ "timezone": "Europe/Madrid", "week_start": 0 }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["display_name"], "Ada Lovelace");
    assert_eq!(body["timezone"], "Europe/Madrid");
    assert_eq!(body["week_start"], 0);

    let res = patch_me(&app, &ada, &json!({ "week_start": 6 })).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await["week_start"], 6);

    assert_eq!(get_me(&app, &bob).await, bob_before);
}

#[sqlx::test]
async fn only_timezone_names_listed_by_postgres_are_accepted(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let before = get_me(&app, &token).await;

    for name in [
        "Mars/Olympus_Mons",
        "UTC+3",
        "PST",
        "europe/madrid",
        "",
        "Europe/Ma\u{0}drid",
    ] {
        let body = json!({ "display_name": "Changed", "timezone": name });
        let res = patch_me(&app, &token, &body).await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, name).await;
        assert_eq!(get_me(&app, &token).await, before, "{name}");
    }

    for name in ["Etc/GMT+3", "Europe/Madrid", "UTC"] {
        let res = patch_me(&app, &token, &json!({ "timezone": name })).await;
        assert_eq!(res.status(), StatusCode::OK, "{name}");
        assert_eq!(json_body(res).await["timezone"], name);
    }
}

#[sqlx::test]
async fn invalid_updates_are_rejected_and_change_nothing(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let before = get_me(&app, &token).await;

    let cases = [
        ("null display_name", json!({ "display_name": null })),
        ("null timezone", json!({ "timezone": null })),
        ("null week_start", json!({ "week_start": null })),
        ("blank display_name", json!({ "display_name": "   " })),
        ("week_start below 0", json!({ "week_start": -1 })),
        ("week_start above 6", json!({ "week_start": 7 })),
        (
            "email is not updatable",
            json!({ "email": "eve@example.com" }),
        ),
    ];
    for (case, body) in cases {
        let res = patch_me(&app, &token, &body).await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, case).await;
    }

    assert_eq!(get_me(&app, &token).await, before);
}
