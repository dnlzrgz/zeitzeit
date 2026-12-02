mod common;

use axum::{http::StatusCode, response::Response};
use serde_json::json;
use sqlx::PgPool;

use common::{
    PASSWORD, PROJECTS, TestClient, assert_problem, json_body, login, seed_user, test_app,
};

/// Seeds user and returns the session token.
async fn token_for(app: &TestClient, pool: &PgPool, email: &str) -> String {
    seed_user(pool, email, PASSWORD).await;
    login(app, email, PASSWORD).await
}

/// POSTs a project and returns the response as is.
async fn post_project(app: &TestClient, token: &str, name: &str) -> Response {
    app.post(PROJECTS)
        .bearer(token)
        .json(&json!({ "name": name }))
        .send()
        .await
}

/// Creates a project and asserts that it succeeded.
async fn create_project(app: &TestClient, token: &str, name: &str) {
    let res = post_project(app, token, name).await;
    assert_eq!(res.status(), StatusCode::CREATED, "creating {name}");
}

/// Lists projects and returns their names and the next cursor.
async fn list_names(app: &TestClient, token: &str, query: &str) -> (Vec<String>, Option<String>) {
    let res = app
        .get(&format!("{PROJECTS}?{query}"))
        .bearer(token)
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::OK, "listing with {query:?}");

    let body = json_body(res).await;
    let names = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .collect();
    (names, body["next_cursor"].as_str().map(str::to_owned))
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

    create_project(&app, &token, "ZeitZeit").await;

    let res = post_project(&app, &token, "zeitzeit").await;
    assert_problem(res, StatusCode::CONFLICT, "same name, other case").await;
}

#[sqlx::test]
async fn list_pages_through_projects_ordered_by_name_ignoring_case(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    for name in ["beta", "Alpha", "gamma"] {
        create_project(&app, &token, name).await;
    }

    let (first, cursor) = list_names(&app, &token, "limit=2").await;
    assert_eq!(first, ["Alpha", "beta"]);

    let cursor = cursor.expect("a second page");
    let (second, cursor) = list_names(&app, &token, &format!("limit=2&cursor={cursor}")).await;
    assert_eq!(second, ["gamma"]);
    assert_eq!(cursor, None);
}

#[sqlx::test]
async fn list_filters_by_archived_and_shows_only_own_projects(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    create_project(&app, &ada, "Active").await;
    create_project(&app, &ada, "Old").await;
    create_project(&app, &bob, "Bob's").await;
    // No archive endpoint yet.
    sqlx::query("UPDATE projects SET archived_at = now() WHERE name = 'Old'")
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(list_names(&app, &ada, "").await.0, ["Active", "Old"]);
    assert_eq!(list_names(&app, &ada, "archived=true").await.0, ["Old"]);
    assert_eq!(list_names(&app, &ada, "archived=false").await.0, ["Active"]);
}

#[sqlx::test]
async fn list_rejects_an_invalid_cursor(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    // Not base64, and base64 of "not json".
    for cursor in ["not.base64", "bm90IGpzb24"] {
        let res = app
            .get(&format!("{PROJECTS}?cursor={cursor}"))
            .bearer(&token)
            .send()
            .await;
        assert_problem(res, StatusCode::BAD_REQUEST, cursor).await;
    }
}
