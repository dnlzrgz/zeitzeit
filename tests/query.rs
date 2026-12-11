mod common;

use axum::http::StatusCode;
use sqlx::PgPool;

use common::{PROJECTS, assert_problem, test_app, token_for};

#[sqlx::test]
async fn a_bad_query_value_names_the_parameter_and_hides_library_text(pool: PgPool) {
    let app = test_app(pool.clone());
    let token = token_for(&app, &pool, "ada@example.com").await;

    let cases = [
        ("limit=abc", "invalid value for query parameter `limit`"),
        (
            "archived=maybe",
            "invalid value for query parameter `archived`",
        ),
        // A repeated parameter fails at the root, so no name is given.
        ("limit=1&limit=2", "invalid query string"),
    ];

    for (query, detail) in cases {
        let res = app
            .get(&format!("{PROJECTS}?{query}"))
            .bearer(&token)
            .send()
            .await;
        let body = assert_problem(res, StatusCode::BAD_REQUEST, query).await;
        assert_eq!(body["code"], "bad_request", "{query}");
        assert_eq!(body["detail"], detail, "{query}");
    }
}
