mod common;

use std::time::Duration;

use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::task::JoinHandle;
use uuid::Uuid;

use common::{
    PROJECTS, TAGS, TIME_ENTRIES, TestClient, assert_problem, json_body, test_app, token_for,
};

const START: &str = "/api/v1/time-entries/start";
const STOP: &str = "/api/v1/time-entries/stop";
const CURRENT: &str = "/api/v1/time-entries/current";

async fn create_named(app: &TestClient, token: &str, uri: &str, name: &str) -> String {
    let res = app
        .post(uri)
        .bearer(token)
        .json(&json!({ "name": name }))
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::CREATED, "creating {name}");
    json_body(res).await["id"].as_str().unwrap().to_owned()
}

async fn create_project(app: &TestClient, token: &str, name: &str) -> String {
    create_named(app, token, PROJECTS, name).await
}

async fn create_tag(app: &TestClient, token: &str, name: &str) -> String {
    create_named(app, token, TAGS, name).await
}

async fn archive_project(app: &TestClient, token: &str, id: &str) {
    let res = app
        .patch(&format!("{PROJECTS}/{id}"))
        .bearer(token)
        .json(&json!({ "archived": true }))
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::OK);
}

async fn post_entry(app: &TestClient, token: &str, body: &Value) -> Response {
    app.post(TIME_ENTRIES).bearer(token).json(body).send().await
}

/// A stopped entry with the given times and nothing else.
fn entry(started_at: &str, stopped_at: &str) -> Value {
    json!({ "started_at": started_at, "stopped_at": stopped_at })
}

/// Creates an entry, asserting that it succeeded, and returns its body.
async fn create_entry(app: &TestClient, token: &str, body: &Value) -> Value {
    let res = post_entry(app, token, body).await;
    assert_eq!(res.status(), StatusCode::CREATED, "creating {body}");
    json_body(res).await
}

async fn start(app: &TestClient, token: &str, body: &Value) -> Response {
    app.post(START).bearer(token).json(body).send().await
}

async fn patch_entry(app: &TestClient, token: &str, id: &str, body: &Value) -> Response {
    app.patch(&format!("{TIME_ENTRIES}/{id}"))
        .bearer(token)
        .json(body)
        .send()
        .await
}

/// GETs an entry and returns its body, asserting that it exists.
async fn get_entry(app: &TestClient, token: &str, id: &str) -> Value {
    let res = app
        .get(&format!("{TIME_ENTRIES}/{id}"))
        .bearer(token)
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::OK, "getting {id}");
    json_body(res).await
}

fn id_of(entry: &Value) -> &str {
    entry["id"].as_str().unwrap()
}

/// Lists entries and returns their descriptions and the next cursor.
async fn list(app: &TestClient, token: &str, query: &str) -> (Vec<String>, Option<String>) {
    let res = app
        .get(&format!("{TIME_ENTRIES}?{query}"))
        .bearer(token)
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::OK, "listing with {query:?}");

    let body = json_body(res).await;
    let descriptions = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["description"].as_str().unwrap().to_owned())
        .collect();
    (
        descriptions,
        body["next_cursor"].as_str().map(str::to_owned),
    )
}

async fn count_entries(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM time_entries")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn create_stores_a_stopped_entry_with_its_project_and_tags(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let project = create_project(&app, &token, "ZeitZeit").await;
    let mut tags = vec![
        create_tag(&app, &token, "a").await,
        create_tag(&app, &token, "b").await,
    ];

    let body = json!({
        "project_id": project,
        "description": "  first line\r\nsecond line \n",
        "tag_ids": [tags[1], tags[0], tags[1]],
        "started_at": "2026-01-05T10:00:00+01:00",
        "stopped_at": "2026-01-05T09:30:00Z",
    });
    let res = post_entry(&app, &token, &body).await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let location = res.headers()["location"].to_str().unwrap().to_owned();
    let created = json_body(res).await;

    assert_eq!(location, format!("{TIME_ENTRIES}/{}", id_of(&created)));
    assert_eq!(created["project_id"], project);
    assert_eq!(created["description"], "first line\nsecond line");
    tags.sort();
    assert_eq!(
        created["tag_ids"],
        json!(tags),
        "deduplicated, ordered by id"
    );
    assert_eq!(created["started_at"], "2026-01-05T09:00:00Z");
    assert_eq!(created["running"], false);
    assert_eq!(get_entry(&app, &token, id_of(&created)).await, created);
}

#[sqlx::test]
async fn invalid_entries_are_rejected_and_not_stored(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let cases = [
        (
            "missing stopped_at",
            json!({ "started_at": "2026-01-05T09:00:00Z" }),
        ),
        (
            "no offset",
            entry("2026-01-05T09:00:00", "2026-01-05T10:00:00"),
        ),
        (
            "same times",
            entry("2026-01-05T09:00:00Z", "2026-01-05T09:00:00Z"),
        ),
        (
            "stopped before started",
            entry("2026-01-05T09:00:00Z", "2026-01-05T08:00:00Z"),
        ),
        (
            "signed year",
            entry("-9000-01-01T00:00:00Z", "2026-01-05T10:00:00Z"),
        ),
        (
            "five-digit year",
            entry("2026-01-05T09:00:00Z", "+10000-01-01T00:00:00Z"),
        ),
        (
            "year 10000 in UTC",
            entry("2026-01-05T09:00:00Z", "9999-12-31T23:00:00-05:00"),
        ),
        (
            "control character in description",
            json!({ "description": "a\u{7}b", "started_at": "2026-01-05T09:00:00Z",
                    "stopped_at": "2026-01-05T10:00:00Z" }),
        ),
    ];
    for (case, body) in cases {
        let res = post_entry(&app, &token, &body).await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, case).await;
    }

    assert_eq!(count_entries(&pool).await, 0);
}

#[sqlx::test]
async fn the_first_and_last_instants_of_the_year_range_are_stored_unchanged(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let created = create_entry(
        &app,
        &token,
        &entry("0001-01-01T00:00:00Z", "9999-12-31T23:59:59.999999Z"),
    )
    .await;

    assert_eq!(created["started_at"], "0001-01-01T00:00:00Z");
    assert_eq!(created["stopped_at"], "9999-12-31T23:59:59.999999Z");
}

#[sqlx::test]
async fn unknown_or_foreign_projects_and_tags_are_not_found_and_nothing_is_written(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    let bobs_project = create_project(&app, &bob, "Bob's").await;
    let bobs_tag = create_tag(&app, &bob, "Bob's").await;
    let adas_tag = create_tag(&app, &ada, "Ada's").await;
    let existing = create_entry(
        &app,
        &ada,
        &entry("2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z"),
    )
    .await;

    let times = entry("2026-01-06T09:00:00Z", "2026-01-06T10:00:00Z");
    let with = |field: &str, value: Value| {
        let mut body = times.clone();
        body[field] = value;
        body
    };

    let res = post_entry(&app, &ada, &with("project_id", json!(bobs_project))).await;
    let body = assert_problem(res, StatusCode::NOT_FOUND, "foreign project").await;
    assert_eq!(body["detail"], "project not found");
    assert_eq!(body["code"], "project_not_found");
    let res = post_entry(&app, &ada, &with("tag_ids", json!([adas_tag, bobs_tag]))).await;
    let body = assert_problem(res, StatusCode::NOT_FOUND, "one foreign tag").await;
    assert_eq!(body["detail"], "tag not found");
    assert_eq!(body["code"], "tag_not_found");
    let res = start(&app, &ada, &json!({ "tag_ids": [bobs_tag] })).await;
    assert_problem(res, StatusCode::NOT_FOUND, "start with a foreign tag").await;
    assert_eq!(
        count_entries(&pool).await,
        1,
        "the inserts were rolled back"
    );

    // The description change is rolled back with the failed tag change.
    let res = patch_entry(
        &app,
        &ada,
        id_of(&existing),
        &json!({ "description": "changed", "tag_ids": [bobs_tag] }),
    )
    .await;
    assert_problem(res, StatusCode::NOT_FOUND, "patch with a foreign tag").await;
    let res = patch_entry(
        &app,
        &ada,
        id_of(&existing),
        &json!({ "project_id": bobs_project }),
    )
    .await;
    assert_problem(res, StatusCode::NOT_FOUND, "patch with a foreign project").await;
    assert_eq!(get_entry(&app, &ada, id_of(&existing)).await, existing);
}

#[sqlx::test]
async fn timer_starts_shows_as_current_and_stops(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let res = start(&app, &token, &json!({ "description": "writing" })).await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let started = json_body(res).await;
    assert_eq!(started["running"], true);
    assert_eq!(started["stopped_at"], Value::Null);

    let res = app.get(CURRENT).bearer(&token).send().await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await, started);

    let res = app.post(STOP).bearer(&token).send().await;
    assert_eq!(res.status(), StatusCode::OK);
    let stopped = json_body(res).await;
    assert_eq!(stopped["id"], started["id"]);
    assert_eq!(stopped["running"], false);
    assert!(stopped["stopped_at"].is_string());

    let res = app.get(CURRENT).bearer(&token).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "current after stop").await;
    let res = app.post(STOP).bearer(&token).send().await;
    let body = assert_problem(res, StatusCode::CONFLICT, "second stop").await;
    assert_eq!(body["detail"], "no timer is running");
    assert_eq!(body["code"], "no_timer_running");
}

#[sqlx::test]
async fn starting_while_a_timer_runs_is_a_conflict(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let res = start(&app, &token, &json!({})).await;
    let first = json_body(res).await;

    let res = start(&app, &token, &json!({ "description": "second" })).await;
    let body = assert_problem(res, StatusCode::CONFLICT, "second start").await;
    assert_eq!(body["detail"], "a timer is already running");
    assert_eq!(body["code"], "timer_running");

    assert_eq!(count_entries(&pool).await, 1);
    let res = app.get(CURRENT).bearer(&token).send().await;
    assert_eq!(json_body(res).await, first);
}

#[sqlx::test]
async fn concurrent_starts_leave_exactly_one_running_timer(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let tasks: Vec<_> = (0..8)
        .map(|_| tokio::spawn(app.post(START).bearer(&token).json(&json!({})).send()))
        .collect();
    let mut created = 0;
    for task in tasks {
        let res = task.await.unwrap();
        if res.status() == StatusCode::CREATED {
            created += 1;
        } else {
            // The specific detail, not the generic unique-violation one.
            let body = assert_problem(res, StatusCode::CONFLICT, "losing start").await;
            assert_eq!(body["detail"], "a timer is already running");
            assert_eq!(body["code"], "timer_running");
        }
    }

    assert_eq!(created, 1);
    assert_eq!(count_entries(&pool).await, 1);
}

#[sqlx::test]
async fn stopping_a_timer_that_starts_in_the_future_is_rejected(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let res = start(&app, &token, &json!({})).await;
    let id = json_body(res).await["id"].as_str().unwrap().to_owned();
    let res = patch_entry(
        &app,
        &token,
        &id,
        &json!({ "started_at": "2999-01-01T00:00:00Z" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    let res = app.post(STOP).bearer(&token).send().await;
    let body = assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, "stop").await;
    assert_eq!(body["detail"], "stopped_at must be after started_at");
    assert_eq!(get_entry(&app, &token, &id).await["running"], true);
}

#[sqlx::test]
async fn archived_projects_take_no_new_entries_but_keep_existing_ones_editable(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let old = create_project(&app, &token, "Old").await;
    let mut on_old = entry("2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    on_old["project_id"] = json!(old);
    let kept = create_entry(&app, &token, &on_old).await;
    let other = create_entry(
        &app,
        &token,
        &entry("2026-01-06T09:00:00Z", "2026-01-06T10:00:00Z"),
    )
    .await;
    archive_project(&app, &token, &old).await;

    let res = post_entry(&app, &token, &on_old).await;
    let body = assert_problem(res, StatusCode::CONFLICT, "create").await;
    assert_eq!(body["detail"], "project is archived");
    assert_eq!(body["code"], "project_archived");
    let res = start(&app, &token, &json!({ "project_id": old })).await;
    assert_problem(res, StatusCode::CONFLICT, "start").await;
    let res = patch_entry(&app, &token, id_of(&other), &json!({ "project_id": old })).await;
    assert_problem(res, StatusCode::CONFLICT, "move").await;
    assert_eq!(get_entry(&app, &token, id_of(&other)).await, other);
    assert_eq!(count_entries(&pool).await, 2);

    // A client sending the whole entry back repeats the archived project.
    let res = patch_entry(
        &app,
        &token,
        id_of(&kept),
        &json!({ "project_id": old, "description": "fixed typo" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await["description"], "fixed typo");
}

#[sqlx::test]
async fn update_changes_only_the_given_fields_and_can_clear_project_and_tags(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let project = create_project(&app, &token, "ZeitZeit").await;
    let tag = create_tag(&app, &token, "billable").await;
    let created = create_entry(
        &app,
        &token,
        &json!({
            "project_id": project, "description": "draft", "tag_ids": [tag],
            "started_at": "2026-01-05T09:00:00Z", "stopped_at": "2026-01-05T10:00:00Z",
        }),
    )
    .await;
    let id = id_of(&created);

    let res = patch_entry(
        &app,
        &token,
        id,
        &json!({ "stopped_at": "2026-01-05T11:00:00Z" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let longer = json_body(res).await;
    assert_eq!(longer["stopped_at"], "2026-01-05T11:00:00Z");
    for field in ["project_id", "description", "tag_ids", "started_at"] {
        assert_eq!(longer[field], created[field], "{field} unchanged");
    }

    let res = patch_entry(
        &app,
        &token,
        id,
        &json!({ "project_id": null, "tag_ids": [] }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cleared = json_body(res).await;
    assert_eq!(cleared["project_id"], Value::Null);
    assert_eq!(cleared["tag_ids"], json!([]));
    assert_eq!(cleared["description"], "draft");

    let cases = [
        ("null description", json!({ "description": null })),
        ("null tag_ids", json!({ "tag_ids": null })),
        ("null stopped_at", json!({ "stopped_at": null })),
        (
            "stopped before started",
            json!({ "started_at": "2026-01-05T12:00:00Z" }),
        ),
        (
            "signed year",
            json!({ "started_at": "-9000-01-01T00:00:00Z" }),
        ),
        (
            "year 0 in UTC",
            json!({ "started_at": "0001-01-01T00:30:00+01:00" }),
        ),
        (
            "five-digit year",
            json!({ "stopped_at": "+10000-01-01T00:00:00Z" }),
        ),
    ];
    for (case, body) in cases {
        let res = patch_entry(&app, &token, id, &body).await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, case).await;
    }
    assert_eq!(get_entry(&app, &token, id).await, cleared);
}

#[sqlx::test]
async fn updated_at_moves_only_when_something_changes(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let tag = create_tag(&app, &token, "billable").await;
    let mut body = entry("2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    body["tag_ids"] = json!([tag]);
    let created = create_entry(&app, &token, &body).await;
    let id = id_of(&created);
    assert_eq!(created["updated_at"], created["created_at"]);

    for same in [json!({}), json!({ "tag_ids": [tag] })] {
        let res = patch_entry(&app, &token, id, &same).await;
        assert_eq!(json_body(res).await, created, "{same}");
    }

    // A change of tags alone is a change of the entry.
    let res = patch_entry(&app, &token, id, &json!({ "tag_ids": [] })).await;
    assert_ne!(json_body(res).await["updated_at"], created["updated_at"]);
}

#[sqlx::test]
async fn another_users_entry_is_not_found_and_stays_unchanged(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    let res = start(&app, &ada, &json!({ "description": "Ada's" })).await;
    let adas = json_body(res).await;
    let uri = format!("{TIME_ENTRIES}/{}", id_of(&adas));

    let res = app
        .get(&format!(
            "{TIME_ENTRIES}/00000000-0000-0000-0000-000000000000"
        ))
        .bearer(&bob)
        .send()
        .await;
    let expected = assert_problem(res, StatusCode::NOT_FOUND, "missing entry").await;

    let res = app.get(&uri).bearer(&bob).send().await;
    let body = assert_problem(res, StatusCode::NOT_FOUND, "get").await;
    assert_eq!(body, expected, "a foreign entry looks like a missing one");
    let res = patch_entry(&app, &bob, id_of(&adas), &json!({ "description": "Bob's" })).await;
    assert_problem(res, StatusCode::NOT_FOUND, "patch").await;
    let res = app.delete(&uri).bearer(&bob).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "delete").await;
    let res = app.get(CURRENT).bearer(&bob).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "current").await;
    let res = app.post(STOP).bearer(&bob).send().await;
    assert_problem(res, StatusCode::CONFLICT, "stop").await;
    let (bobs, _) = list(&app, &bob, "").await;
    assert!(bobs.is_empty());

    assert_eq!(get_entry(&app, &ada, id_of(&adas)).await, adas);
}

#[sqlx::test]
async fn delete_removes_the_entry(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let res = start(&app, &token, &json!({})).await;
    let uri = format!("{TIME_ENTRIES}/{}", id_of(&json_body(res).await));

    let res = app.delete(&uri).bearer(&token).send().await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let res = app.delete(&uri).bearer(&token).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "second delete").await;
    assert_eq!(count_entries(&pool).await, 0);
}

#[sqlx::test]
async fn list_pages_newest_first_and_filters_by_project_and_tag(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let project = create_project(&app, &token, "ZeitZeit").await;
    let tag = create_tag(&app, &token, "billable").await;
    for (day, project_id, tag_ids) in [
        ("05", Value::Null, json!([])),
        ("06", json!(project), json!([tag])),
        ("07", json!(project), json!([])),
    ] {
        create_entry(
            &app,
            &token,
            &json!({
                "description": day, "project_id": project_id, "tag_ids": tag_ids,
                "started_at": format!("2026-01-{day}T09:00:00Z"),
                "stopped_at": format!("2026-01-{day}T10:00:00Z"),
            }),
        )
        .await;
    }

    let (first, cursor) = list(&app, &token, "limit=2").await;
    assert_eq!(first, ["07", "06"]);
    let cursor = cursor.expect("a second page");
    let (second, cursor) = list(&app, &token, &format!("limit=2&cursor={cursor}")).await;
    assert_eq!((second, cursor), (vec!["05".to_owned()], None));

    assert_eq!(
        list(&app, &token, &format!("project_id={project}")).await.0,
        ["07", "06"]
    );
    assert_eq!(list(&app, &token, &format!("tag_id={tag}")).await.0, ["06"]);
}

/// Europe/Madrid moves from +01:00 to +02:00 at 02:00 on 2026-03-29, so that
/// local day lasts 23 hours, from 2026-03-28T23:00Z to 2026-03-29T22:00Z.
#[sqlx::test]
async fn date_filters_use_local_days_across_dst_and_midnight(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    sqlx::query("UPDATE users SET timezone = 'Europe/Madrid'")
        .execute(&pool)
        .await
        .unwrap();

    for (description, started_at, stopped_at) in [
        // 23:30 local on the 28th, running past midnight. Counts on the 28th.
        (
            "28th, crossing midnight",
            "2026-03-28T22:30:00Z",
            "2026-03-29T00:30:00Z",
        ),
        // Still the 28th in UTC, already the 29th locally.
        (
            "29th, early",
            "2026-03-28T23:30:00Z",
            "2026-03-29T00:00:00Z",
        ),
        // 23:30 local after the change to summer time.
        ("29th, late", "2026-03-29T21:30:00Z", "2026-03-29T21:45:00Z"),
        // Still the 29th with a fixed +01:00 offset, the 30th locally.
        (
            "30th, early",
            "2026-03-29T22:30:00Z",
            "2026-03-29T23:00:00Z",
        ),
    ] {
        let mut body = entry(started_at, stopped_at);
        body["description"] = json!(description);
        create_entry(&app, &token, &body).await;
    }

    let day = |from: &str, to: &str| format!("from=2026-03-{from}&to=2026-03-{to}");
    assert_eq!(
        list(&app, &token, &day("29", "29")).await.0,
        ["29th, late", "29th, early"]
    );
    assert_eq!(
        list(&app, &token, &day("28", "28")).await.0,
        ["28th, crossing midnight"]
    );
    assert_eq!(
        list(&app, &token, &day("30", "30")).await.0,
        ["30th, early"]
    );
    assert_eq!(
        list(&app, &token, "from=2026-03-30").await.0,
        ["30th, early"]
    );
    assert_eq!(
        list(&app, &token, "to=2026-03-28").await.0,
        ["28th, crossing midnight"]
    );
}

/// Entries with the same start time are ordered by id, and a page can end
/// inside such a group without skipping or repeating a row.
#[sqlx::test]
async fn pages_split_a_group_of_equal_start_times_by_id(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let user_id: Uuid = sqlx::query_scalar("SELECT id FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();

    // Inserted in ascending id order, which is the opposite of the list order.
    for (id, description, started_at) in [
        (1, "newer", "2026-01-05T12:00:00Z"),
        (2, "tie 2", "2026-01-05T09:00:00Z"),
        (3, "tie 3", "2026-01-05T09:00:00Z"),
        (4, "tie 4", "2026-01-05T09:00:00Z"),
        (5, "older 5", "2026-01-05T08:00:00Z"),
        (6, "older 6", "2026-01-05T07:00:00Z"),
    ] {
        sqlx::query(
            "INSERT INTO time_entries (id, user_id, description, started_at, stopped_at)
             VALUES ($1, $2, $3, $4::timestamptz, $4::timestamptz + interval '1 minute')",
        )
        .bind(Uuid::from_u128(id))
        .bind(user_id)
        .bind(description)
        .bind(started_at)
        .execute(&pool)
        .await
        .unwrap();
    }

    // The pages end after "tie 4" and after "tie 2", on both sides of a tie.
    let mut listed = Vec::new();
    let mut query = "limit=2".to_owned();
    for _ in 0..4 {
        let (page, cursor) = list(&app, &token, &query).await;
        listed.extend(page);
        let Some(cursor) = cursor else { break };
        query = format!("limit=2&cursor={cursor}");
    }

    assert_eq!(
        listed,
        ["newer", "tie 4", "tie 3", "tie 2", "older 5", "older 6"]
    );
}

#[sqlx::test]
async fn list_rejects_empty_filter_values(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    for query in ["from=", "to=", "from=&to=", "project_id=", "tag_id="] {
        let res = app
            .get(&format!("{TIME_ENTRIES}?{query}"))
            .bearer(&token)
            .send()
            .await;
        let body = assert_problem(res, StatusCode::BAD_REQUEST, query).await;
        assert_eq!(body["code"], "bad_request", "{query}");
    }
}

#[sqlx::test]
async fn list_rejects_reversed_or_unrepresentable_date_ranges(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    for query in [
        "from=2026-03-02&to=2026-03-01",
        "from=-5000-01-01",
        "to=%2B20000-01-01",
    ] {
        let res = app
            .get(&format!("{TIME_ENTRIES}?{query}"))
            .bearer(&token)
            .send()
            .await;
        assert_problem(res, StatusCode::BAD_REQUEST, query).await;
    }
}

#[sqlx::test]
async fn a_project_locked_past_the_lock_timeout_is_a_503(pool: PgPool) {
    // The test pool has none of the app's timeouts.
    let options = (*pool.connect_options())
        .clone()
        .options([("lock_timeout", "100")]);
    let app_pool = PgPoolOptions::new().connect_with(options).await.unwrap();
    let app = test_app(app_pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let project = create_project(&app, &token, "ZeitZeit").await;

    let mut lock = pool.begin().await.unwrap();
    sqlx::query("SELECT FROM projects WHERE id = $1 FOR UPDATE")
        .bind(project.parse::<Uuid>().unwrap())
        .execute(&mut *lock)
        .await
        .unwrap();

    let mut body = entry("2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    body["project_id"] = json!(project);
    let res = post_entry(&app, &token, &body).await;
    assert_problem(res, StatusCode::SERVICE_UNAVAILABLE, "locked project").await;

    lock.rollback().await.unwrap();
    assert_eq!(count_entries(&pool).await, 0);
    // sqlx::test can't drop the database while this pool holds connections.
    app_pool.close().await;
}

/// Waits until some statement of this database waits for a lock.
async fn wait_for_a_lock_wait(pool: &PgPool, request: &JoinHandle<Response>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                 SELECT FROM pg_locks l JOIN pg_stat_activity a USING (pid)
                  WHERE NOT l.granted AND a.datname = current_database())",
        )
        .fetch_one(pool)
        .await
        .unwrap()
        {
            assert!(
                !request.is_finished(),
                "the request finished without waiting on a lock"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the request waits on a lock");
}

#[sqlx::test]
async fn adding_a_tag_that_is_being_deleted_is_a_tag_not_found(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let tag = create_tag(&app, &token, "billable").await;
    let mut body = entry("2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    body["tag_ids"] = json!([tag]);
    create_entry(&app, &token, &body).await;
    let id = id_of(
        &create_entry(
            &app,
            &token,
            &entry("2026-01-05T11:00:00Z", "2026-01-05T12:00:00Z"),
        )
        .await,
    )
    .to_owned();

    // Stands in for a tag delete that has not committed yet.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM tags WHERE id = $1")
        .bind(tag.parse::<Uuid>().unwrap())
        .execute(&mut *tx)
        .await
        .unwrap();

    let patch_app = app.clone();
    let patch_token = token.clone();
    let patch_id = id.clone();
    let request = tokio::spawn(async move {
        patch_entry(
            &patch_app,
            &patch_token,
            &patch_id,
            &json!({ "tag_ids": [tag] }),
        )
        .await
    });
    wait_for_a_lock_wait(&pool, &request).await;
    tx.commit().await.unwrap();

    let res = request.await.unwrap();
    let body = assert_problem(res, StatusCode::NOT_FOUND, "racing patch").await;
    assert_eq!(body["code"], "tag_not_found");
    assert_eq!(get_entry(&app, &token, &id).await["tag_ids"], json!([]));
}

#[sqlx::test]
async fn deleting_a_tag_does_not_deadlock_with_a_write_that_holds_its_entry(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let tag = create_tag(&app, &token, "billable").await;
    let mut body = entry("2026-01-05T09:00:00Z", "2026-01-05T10:00:00Z");
    body["tag_ids"] = json!([tag]);
    let id = id_of(&create_entry(&app, &token, &body).await)
        .parse::<Uuid>()
        .unwrap();

    // Stands in for a PATCH that has locked the entry and is about to take
    // the tag off it.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT FROM time_entries WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();

    let delete_app = app.clone();
    let delete_token = token.clone();
    let request = tokio::spawn(async move {
        delete_app
            .delete(&format!("{TAGS}/{tag}"))
            .bearer(&delete_token)
            .send()
            .await
    });
    wait_for_a_lock_wait(&pool, &request).await;
    sqlx::query("DELETE FROM time_entry_tags WHERE time_entry_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .expect("the delete does not hold the link while it waits for the entry");
    tx.commit().await.unwrap();

    assert_eq!(request.await.unwrap().status(), StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn deleting_a_project_locks_its_entries_in_id_order(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;
    let project = create_project(&app, &token, "ZeitZeit").await;
    let (first, second) = (Uuid::from_u128(1), Uuid::from_u128(2));
    // The larger id goes in first, so that the SET NULL cascade without the
    // entry locks reaches it before the smaller one.
    for id in [second, first] {
        sqlx::query(
            "INSERT INTO time_entries (id, user_id, project_id, started_at, stopped_at)
             SELECT $1, user_id, id, now() - interval '1 hour', now()
               FROM projects WHERE id = $2::uuid",
        )
        .bind(id)
        .bind(&project)
        .execute(&pool)
        .await
        .unwrap();
    }

    // Stands in for a tag delete, which locks its entries in id order.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT FROM time_entries WHERE id = $1 FOR UPDATE")
        .bind(first)
        .execute(&mut *tx)
        .await
        .unwrap();

    let delete_app = app.clone();
    let delete_token = token.clone();
    let request = tokio::spawn(async move {
        delete_app
            .delete(&format!("{PROJECTS}/{project}"))
            .bearer(&delete_token)
            .send()
            .await
    });
    wait_for_a_lock_wait(&pool, &request).await;
    sqlx::query("SELECT FROM time_entries WHERE id = $1 FOR UPDATE")
        .bind(second)
        .execute(&mut *tx)
        .await
        .expect("the delete does not hold the later entry while it waits for the earlier one");
    tx.commit().await.unwrap();

    assert_eq!(request.await.unwrap().status(), StatusCode::NO_CONTENT);
}
