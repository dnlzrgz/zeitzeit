mod common;

use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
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

/// Creates a project and asserts that it succeeded and returns the id.
async fn create_project(app: &TestClient, token: &str, name: &str) -> String {
    let res = post_project(app, token, name).await;
    assert_eq!(res.status(), StatusCode::CREATED, "creating {name}");
    json_body(res).await["id"].as_str().unwrap().to_owned()
}

/// PATCHes a project and returns the response as is.
async fn patch_project(app: &TestClient, token: &str, id: &str, body: &Value) -> Response {
    app.patch(&format!("{PROJECTS}/{id}"))
        .bearer(token)
        .json(body)
        .send()
        .await
}

/// GETs a project and returns its body, asserting that it exists.
async fn get_project(app: &TestClient, token: &str, id: &str) -> Value {
    let res = app
        .get(&format!("{PROJECTS}/{id}"))
        .bearer(token)
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::OK, "getting {id}");
    json_body(res).await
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
    let body = assert_problem(res, StatusCode::CONFLICT, "same name, other case").await;
    assert_eq!(body["detail"], "a project with this name already exists");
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

#[sqlx::test]
async fn get_returns_own_project(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let id = create_project(&app, &token, "ZeitZeit").await;

    let res = app
        .get(&format!("{PROJECTS}/{id}"))
        .bearer(&token)
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::OK);

    let body = json_body(res).await;
    assert_eq!(body["id"], id);
    assert_eq!(body["name"], "ZeitZeit");
    assert_eq!(body["archived"], false);
}

#[sqlx::test]
async fn another_users_project_is_not_found(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    let adas = create_project(&app, &ada, "Ada's").await;

    let res = app
        .get(&format!("{PROJECTS}/{adas}"))
        .bearer(&bob)
        .send()
        .await;
    let foreign = assert_problem(res, StatusCode::NOT_FOUND, "another user's project").await;

    let res = app
        .get(&format!("{PROJECTS}/00000000-0000-0000-0000-000000000000"))
        .bearer(&bob)
        .send()
        .await;
    let missing = assert_problem(res, StatusCode::NOT_FOUND, "nonexistent project").await;

    // Identical bodies: One user cannot tell whether another's id exists.
    assert_eq!(foreign, missing);
}

#[sqlx::test]
async fn get_rejects_an_invalid_id(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let res = app
        .get(&format!("{PROJECTS}/not-a-uuid"))
        .bearer(&token)
        .send()
        .await;
    assert_problem(res, StatusCode::BAD_REQUEST, "invalid id").await;
}

#[sqlx::test]
async fn delete_removes_the_project_and_keeps_its_entries(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let id = create_project(&app, &token, "ZeitZeit").await;
    // No time entry endpoints yet.
    sqlx::query(
        "INSERT INTO time_entries (user_id, project_id, started_at, stopped_at)
         SELECT user_id, id, now() - interval '1 hour', now()
           FROM projects WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();

    let uri = format!("{PROJECTS}/{id}");
    let res = app.delete(&uri).bearer(&token).send().await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    let res = app.get(&uri).bearer(&token).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "get after delete").await;
    let res = app.delete(&uri).bearer(&token).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "second delete").await;

    let orphans: i64 =
        sqlx::query_scalar("SELECT count(*) FROM time_entries WHERE project_id IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(orphans, 1);
}

#[sqlx::test]
async fn deleting_another_users_project_is_not_found_and_keeps_it(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    let uri = format!("{PROJECTS}/{}", create_project(&app, &ada, "Ada's").await);

    let res = app.delete(&uri).bearer(&bob).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "another user's project").await;

    let res = app.get(&uri).bearer(&ada).send().await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[sqlx::test]
async fn update_renames_and_archives_keeping_the_first_archived_at(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let id = create_project(&app, &token, "ZeitZeit").await;

    let res = patch_project(&app, &token, &id, &json!({ "name": "  Zeit Zeit  " })).await;
    assert_eq!(res.status(), StatusCode::OK);
    let renamed = json_body(res).await;
    assert_eq!(renamed["name"], "Zeit Zeit");
    assert_eq!(renamed["archived"], false);

    let res = patch_project(&app, &token, &id, &json!({ "archived": true })).await;
    assert_eq!(res.status(), StatusCode::OK);
    let archived = json_body(res).await;
    assert_eq!(archived["archived"], true);
    assert!(archived["archived_at"].is_string());

    // Archiving again is a no-op: neither timestamp moves.
    let res = patch_project(&app, &token, &id, &json!({ "archived": true })).await;
    assert_eq!(res.status(), StatusCode::OK);
    let again = json_body(res).await;
    assert_eq!(again["archived_at"], archived["archived_at"]);
    assert_eq!(again["updated_at"], archived["updated_at"]);

    let res = patch_project(&app, &token, &id, &json!({ "archived": false })).await;
    assert_eq!(res.status(), StatusCode::OK);
    let restored = json_body(res).await;
    assert_eq!(restored["archived"], false);
    assert_eq!(restored["archived_at"], Value::Null);
    assert_eq!(restored["name"], "Zeit Zeit");
}

#[sqlx::test]
async fn empty_update_changes_nothing(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let id = create_project(&app, &token, "ZeitZeit").await;
    let before = get_project(&app, &token, &id).await;

    let res = patch_project(&app, &token, &id, &json!({})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let after = json_body(res).await;

    assert_eq!(after, before);
    assert_eq!(after["updated_at"], after["created_at"]);
}

#[sqlx::test]
async fn invalid_updates_are_rejected_and_change_nothing(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let id = create_project(&app, &token, "ZeitZeit").await;
    let before = get_project(&app, &token, &id).await;

    let cases = [
        ("null name", json!({ "name": null })),
        ("null archived", json!({ "archived": null })),
        // Name rules are covered on create; one case shows PATCH applies them.
        ("blank name", json!({ "name": "   " })),
        ("unknown field", json!({ "color": "red" })),
    ];
    for (case, body) in cases {
        let res = patch_project(&app, &token, &id, &body).await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, case).await;
    }

    assert_eq!(get_project(&app, &token, &id).await, before);
}

#[sqlx::test]
async fn renaming_to_an_existing_name_is_a_conflict_but_changing_case_is_not(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let id = create_project(&app, &token, "ZeitZeit").await;
    create_project(&app, &token, "Other").await;

    let res = patch_project(&app, &token, &id, &json!({ "name": "other" })).await;
    let body = assert_problem(res, StatusCode::CONFLICT, "another project's name").await;
    assert_eq!(body["detail"], "a project with this name already exists");

    let res = patch_project(&app, &token, &id, &json!({ "name": "zeitzeit" })).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await["name"], "zeitzeit");
}

#[sqlx::test]
async fn updating_another_users_project_is_not_found_and_changes_nothing(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    let id = create_project(&app, &ada, "Ada's").await;
    let before = get_project(&app, &ada, &id).await;

    let body = json!({ "name": "Bob's now", "archived": true });
    let res = patch_project(&app, &bob, &id, &body).await;
    assert_problem(res, StatusCode::NOT_FOUND, "another user's project").await;

    assert_eq!(get_project(&app, &ada, &id).await, before);
}

#[sqlx::test]
async fn array_bodies_are_rejected_and_change_nothing(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let id = create_project(&app, &token, "ZeitZeit").await;
    let before = get_project(&app, &token, &id).await;

    // serde would fill the struct by position: name "X", archived true.
    let res = patch_project(&app, &token, &id, &json!(["X", true])).await;
    let body = assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, "array body").await;
    assert_eq!(body["detail"], "request body must be a JSON object");

    assert_eq!(get_project(&app, &token, &id).await, before);
}

#[sqlx::test]
async fn duplicate_json_keys_are_rejected(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let res = app
        .post(PROJECTS)
        .bearer(&token)
        .raw(
            "application/json",
            r#"{"name": "A", "name": "B"}"#.to_owned(),
        )
        .send()
        .await;
    assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, "duplicate key").await;
}

#[sqlx::test]
async fn json_errors_name_the_field_without_a_position(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let id = create_project(&app, &token, "ZeitZeit").await;

    let res = patch_project(&app, &token, &id, &json!({ "name": null })).await;
    let body = assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, "null name").await;
    assert_eq!(
        body["detail"],
        "name: invalid type: null, expected a string"
    );

    let res = app
        .post(PROJECTS)
        .bearer(&token)
        .json(&json!({}))
        .send()
        .await;
    let body = assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, "missing name").await;
    assert_eq!(body["detail"], "missing field `name`");
}

#[sqlx::test]
async fn create_points_to_the_new_project_in_location(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let res = post_project(&app, &token, "ZeitZeit").await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let location = res.headers()["location"].to_str().unwrap().to_owned();
    let id = json_body(res).await["id"].as_str().unwrap().to_owned();

    assert_eq!(location, format!("{PROJECTS}/{id}"));
}
