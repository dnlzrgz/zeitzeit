mod common;

use axum::{
    http::{StatusCode, header},
    response::IntoResponse,
};
use sqlx::PgPool;
use zeitzeit::error::AppError;

use common::{PROJECTS, assert_problem, test_app};

const SOME_ID: &str = "00000000-0000-0000-0000-000000000000";

#[sqlx::test]
async fn unknown_routes_are_problem_json_404s(pool: PgPool) {
    let app = test_app(pool);

    let res = app.get("/api/v1/nope").send().await;
    let body = assert_problem(res, StatusCode::NOT_FOUND, "unknown route").await;
    assert_eq!(body["detail"], "route not found");
    assert_eq!(body["code"], "not_found");

    // Inside a nested router, which inherits the fallback.
    let res = app.get(&format!("{PROJECTS}/{SOME_ID}/")).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "trailing slash").await;
}

#[sqlx::test]
async fn wrong_methods_are_problem_json_405s_with_an_allow_header(pool: PgPool) {
    let app = test_app(pool);

    let res = app.put(&format!("{PROJECTS}/{SOME_ID}")).send().await;
    let allow = res.headers()[header::ALLOW].to_str().unwrap().to_owned();
    assert!(allow.contains("PATCH"), "Allow was {allow:?}");
    let body = assert_problem(res, StatusCode::METHOD_NOT_ALLOWED, "PUT").await;
    assert_eq!(body["detail"], "method not allowed");
    assert_eq!(body["code"], "method_not_allowed");
}

#[sqlx::test]
async fn transient_database_errors_are_503s_with_retry_after(pool: PgPool) {
    // lock_timeout, statement_timeout and deadlock, raised by Postgres itself.
    for sql in [
        "DO $$ BEGIN RAISE EXCEPTION USING ERRCODE = '55P03'; END $$",
        "DO $$ BEGIN RAISE EXCEPTION USING ERRCODE = '57014'; END $$",
        "DO $$ BEGIN RAISE EXCEPTION USING ERRCODE = '40P01'; END $$",
    ] {
        let err = sqlx::query(sql).execute(&pool).await.unwrap_err();

        let res = AppError::from(err).into_response();
        assert_eq!(res.headers()[header::RETRY_AFTER], "2", "{sql}");
        let body = assert_problem(res, StatusCode::SERVICE_UNAVAILABLE, sql).await;
        assert_eq!(body["detail"], "service temporarily unavailable");
        assert_eq!(body["code"], "service_unavailable", "{sql}");
    }
}
