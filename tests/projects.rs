mod common;

use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;

use common::{PASSWORD, PROJECTS, TestClient, assert_problem, login, seed_user, test_app};

/// Seeds user and returns the session token.
async fn token_for(app: &TestClient, pool: &PgPool, email: &str) -> String {
    seed_user(pool, email, PASSWORD).await;
    login(app, email, PASSWORD).await
}

#[sqlx::test]
async fn invalid_project_names_are_rejected_and_not_stored(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let cases = [
        ("missing name", json!({})),
        ("blank name", json!({ "name": "   " })),
        ("name too long", json!({ "name": "a".repeat(201) })),
        ("control character", json!({ "name": "Zeit\nZeit" })),
        (
            "unknown field",
            json!({ "name": "ZeitZeit", "color": "red" }),
        ),
    ];
    for (case, body) in cases {
        let res = app.post(PROJECTS).bearer(&token).json(&body).send().await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, case).await;
    }

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn duplicate_project_name_is_a_conflict_even_with_different_case(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let first = app
        .post(PROJECTS)
        .bearer(&token)
        .json(&json!({ "name": "ZeitZeit" }))
        .send()
        .await;
    assert_eq!(first.status(), StatusCode::CREATED);

    let second = app
        .post(PROJECTS)
        .bearer(&token)
        .json(&json!({ "name": "zeitzeit" }))
        .send()
        .await;
    assert_problem(second, StatusCode::CONFLICT, "same name, other case").await;
}
