mod common;

use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::json;
use sqlx::PgPool;

use common::{API_TOKENS, PROJECTS, TAGS, TIME_ENTRIES, assert_problem, test_app, token_for};

const ID: &str = "00000000-0000-0000-0000-000000000000";

fn encode(key: &serde_json::Value) -> String {
    URL_SAFE_NO_PAD.encode(key.to_string())
}

#[sqlx::test]
async fn an_invalid_cursor_is_a_400_on_every_list(pool: PgPool) {
    let app = test_app(pool.clone());
    // Only a session token can list API tokens.
    let token = token_for(&app, &pool, "ada@example.com").await;

    let name_key = |name: &str| encode(&json!([name, ID]));
    let time_key = |started_at: &str| encode(&json!([started_at, ID]));
    let shared = [
        ("empty", String::new()),
        ("not base64", "not.base64".to_owned()),
        ("base64 of not json", "bm90IGpzb24".to_owned()),
        ("wrong shape", encode(&json!({ "name": "a", "id": ID }))),
        ("a key with one part", encode(&json!([ID]))),
    ];
    // Keys that are well formed for another list, or only for this one.
    let lists = [
        (PROJECTS, vec![("a NUL in the name", name_key("a\u{0}b"))]),
        (TAGS, vec![("a NUL in the name", name_key("a\u{0}b"))]),
        (
            TIME_ENTRIES,
            vec![
                ("a name key", name_key("a")),
                (
                    "a timestamp before year 1",
                    time_key("-9000-01-01T00:00:00Z"),
                ),
                (
                    "a timestamp after year 9999",
                    time_key("+10000-01-01T00:00:00Z"),
                ),
            ],
        ),
        (
            API_TOKENS,
            vec![
                ("a name key", name_key("a")),
                ("a time key", time_key("2026-01-05T09:00:00Z")),
            ],
        ),
    ];

    for (list, extra) in lists {
        for (case, cursor) in shared.iter().chain(&extra) {
            let res = app
                .get(&format!("{list}?cursor={cursor}"))
                .bearer(&token)
                .send()
                .await;
            let context = format!("{list} with {case}");
            let body = assert_problem(res, StatusCode::BAD_REQUEST, &context).await;
            assert_eq!(body["code"], "invalid_cursor", "{context}");
        }
    }
}

#[sqlx::test]
async fn time_entry_cursors_accept_the_first_and_last_year(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    for started_at in ["0001-01-01T00:00:00Z", "9999-12-31T23:59:59Z"] {
        let cursor = encode(&json!([started_at, ID]));
        let res = app
            .get(&format!("{TIME_ENTRIES}?cursor={cursor}"))
            .bearer(&token)
            .send()
            .await;
        assert_eq!(res.status(), StatusCode::OK, "{started_at}");
    }
}
