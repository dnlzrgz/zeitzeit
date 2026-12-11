mod common;

use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use sqlx::PgPool;

use common::{TAGS, TIME_ENTRIES, TestClient, assert_problem, json_body, test_app, token_for};

async fn post_tag(app: &TestClient, token: &str, name: &str) -> Response {
    app.post(TAGS)
        .bearer(token)
        .json(&json!({ "name": name }))
        .send()
        .await
}

/// Creates a tag, asserting that it succeeded, and returns its id.
async fn create_tag(app: &TestClient, token: &str, name: &str) -> String {
    let res = post_tag(app, token, name).await;
    assert_eq!(res.status(), StatusCode::CREATED, "creating {name}");
    json_body(res).await["id"].as_str().unwrap().to_owned()
}

async fn patch_tag(app: &TestClient, token: &str, id: &str, body: &Value) -> Response {
    app.patch(&format!("{TAGS}/{id}"))
        .bearer(token)
        .json(body)
        .send()
        .await
}

/// GETs a tag and returns its body, asserting that it exists.
async fn get_tag(app: &TestClient, token: &str, id: &str) -> Value {
    let res = app.get(&format!("{TAGS}/{id}")).bearer(token).send().await;
    assert_eq!(res.status(), StatusCode::OK, "getting {id}");
    json_body(res).await
}

async fn count_tags(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tags")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn create_points_to_the_new_tag_in_location(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let res = post_tag(&app, &token, "  billable ").await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let location = res.headers()["location"].to_str().unwrap().to_owned();
    let created = json_body(res).await;
    assert_eq!(created["name"], "billable");

    let res = app.get(&location).bearer(&token).send().await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await, created);
}

#[sqlx::test]
async fn tag_names_are_limited_to_100_characters(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let res = post_tag(&app, &token, &"a".repeat(101)).await;
    assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, "101 characters").await;
    assert_eq!(count_tags(&pool).await, 0);

    // The column CHECK must agree with the application's limit.
    create_tag(&app, &token, &"a".repeat(100)).await;
}

#[sqlx::test]
async fn duplicate_tag_names_conflict_on_create_and_rename_ignoring_case(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    create_tag(&app, &token, "Billable").await;
    let other = create_tag(&app, &token, "Other").await;
    let before = get_tag(&app, &token, &other).await;

    let res = post_tag(&app, &token, "billable").await;
    let body = assert_problem(res, StatusCode::CONFLICT, "create").await;
    assert_eq!(body["detail"], "a tag with this name already exists");
    assert_eq!(body["code"], "tag_name_taken");

    let res = patch_tag(&app, &token, &other, &json!({ "name": "BILLABLE" })).await;
    let body = assert_problem(res, StatusCode::CONFLICT, "rename").await;
    assert_eq!(body["detail"], "a tag with this name already exists");
    assert_eq!(body["code"], "tag_name_taken");

    assert_eq!(count_tags(&pool).await, 2);
    assert_eq!(get_tag(&app, &token, &other).await, before);
}

#[sqlx::test]
async fn list_pages_through_own_tags_ordered_by_name_ignoring_case(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    for name in ["beta", "Alpha", "gamma"] {
        create_tag(&app, &ada, name).await;
    }
    create_tag(&app, &bob, "Bob's").await;

    let names = |body: &Value| -> Vec<String> {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    };

    let res = app
        .get(&format!("{TAGS}?limit=2"))
        .bearer(&ada)
        .send()
        .await;
    let first = json_body(res).await;
    assert_eq!(names(&first), ["Alpha", "beta"]);

    let cursor = first["next_cursor"].as_str().expect("a second page");
    let res = app
        .get(&format!("{TAGS}?limit=2&cursor={cursor}"))
        .bearer(&ada)
        .send()
        .await;
    let second = json_body(res).await;
    assert_eq!(names(&second), ["gamma"]);
    assert_eq!(second["next_cursor"], Value::Null);
}

#[sqlx::test]
async fn update_renames_and_an_empty_or_null_update_changes_nothing(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let id = create_tag(&app, &token, "billable").await;

    let res = patch_tag(&app, &token, &id, &json!({})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let unchanged = json_body(res).await;
    assert_eq!(unchanged["name"], "billable");
    assert_eq!(unchanged["updated_at"], unchanged["created_at"]);

    let res = patch_tag(&app, &token, &id, &json!({ "name": null })).await;
    assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, "null name").await;
    assert_eq!(get_tag(&app, &token, &id).await, unchanged);

    let res = patch_tag(&app, &token, &id, &json!({ "name": "Billable" })).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await["name"], "Billable");
}

#[sqlx::test]
async fn another_users_tag_is_not_found_and_stays_unchanged(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    let id = create_tag(&app, &ada, "Ada's").await;
    let before = get_tag(&app, &ada, &id).await;

    let missing = "00000000-0000-0000-0000-000000000000";
    let res = app
        .get(&format!("{TAGS}/{missing}"))
        .bearer(&bob)
        .send()
        .await;
    let expected = assert_problem(res, StatusCode::NOT_FOUND, "missing tag").await;

    let uri = format!("{TAGS}/{id}");
    let res = app.get(&uri).bearer(&bob).send().await;
    let body = assert_problem(res, StatusCode::NOT_FOUND, "get").await;
    assert_eq!(body, expected, "a foreign tag looks like a missing one");

    let res = patch_tag(&app, &bob, &id, &json!({ "name": "Bob's now" })).await;
    assert_problem(res, StatusCode::NOT_FOUND, "patch").await;
    let res = app.delete(&uri).bearer(&bob).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "delete").await;

    assert_eq!(get_tag(&app, &ada, &id).await, before);
}

async fn create_entry(app: &TestClient, token: &str, tag_ids: &[&str]) -> String {
    let res = app
        .post(TIME_ENTRIES)
        .bearer(token)
        .json(&json!({
            "started_at": "2026-01-05T09:00:00Z",
            "stopped_at": "2026-01-05T10:00:00Z",
            "tag_ids": tag_ids,
        }))
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    json_body(res).await["id"].as_str().unwrap().to_owned()
}

async fn get_entry(app: &TestClient, token: &str, id: &str) -> Value {
    let res = app
        .get(&format!("{TIME_ENTRIES}/{id}"))
        .bearer(token)
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    json_body(res).await
}

#[sqlx::test]
async fn delete_removes_the_tag_from_entries_and_bumps_only_those_entries(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    let id = create_tag(&app, &ada, "billable").await;
    let other = create_tag(&app, &ada, "other").await;
    let bobs_tag = create_tag(&app, &bob, "billable").await;
    let tagged = create_entry(&app, &ada, &[&id, &other]).await;
    let untagged = create_entry(&app, &ada, &[&other]).await;
    let bobs = create_entry(&app, &bob, &[&bobs_tag]).await;
    let before = get_entry(&app, &ada, &tagged).await;
    let untagged_before = get_entry(&app, &ada, &untagged).await;
    let bobs_before = get_entry(&app, &bob, &bobs).await;

    let uri = format!("{TAGS}/{id}");
    let res = app.delete(&uri).bearer(&ada).send().await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let res = app.delete(&uri).bearer(&ada).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "second delete").await;

    let after = get_entry(&app, &ada, &tagged).await;
    assert_eq!(after["tag_ids"], json!([other]));
    assert_ne!(after["updated_at"], before["updated_at"]);
    assert_eq!(after["created_at"], before["created_at"]);
    assert_eq!(get_entry(&app, &ada, &untagged).await, untagged_before);
    assert_eq!(get_entry(&app, &bob, &bobs).await, bobs_before);
}
