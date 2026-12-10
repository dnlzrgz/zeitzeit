mod common;

use axum::http::{StatusCode, header};
use serde_json::json;
use sqlx::PgPool;
use zeitzeit::auth::tokens;

use common::{
    API_TOKENS, CHANGE_EMAIL, CHANGE_PASSWORD, LOGOUT, ME, PASSWORD, PROJECTS, TAGS, TIME_ENTRIES,
    TestClient, TestRequest, assert_problem, create_api_token, login, seed_user, test_app,
    token_for,
};

const SOME_ID: &str = "00000000-0000-0000-0000-000000000000";

/// Every route that takes `AuthUser` or `SessionUser`. Add new protected routes
/// here.
fn protected_routes() -> Vec<(&'static str, String)> {
    let mut routes = vec![
        ("POST", LOGOUT.to_owned()),
        ("GET", ME.to_owned()),
        ("PATCH", ME.to_owned()),
    ];
    routes.extend(session_only_routes());
    for base in [PROJECTS, TAGS, TIME_ENTRIES] {
        let item = format!("{base}/{SOME_ID}");
        routes.extend([
            ("GET", base.to_owned()),
            ("POST", base.to_owned()),
            ("GET", item.clone()),
            ("PATCH", item.clone()),
            ("DELETE", item),
        ]);
    }
    for action in ["start", "stop"] {
        routes.push(("POST", format!("{TIME_ENTRIES}/{action}")));
    }
    routes.push(("GET", format!("{TIME_ENTRIES}/current")));
    routes
}

/// Every route that takes `SessionUser`. Add new session-only routes here.
fn session_only_routes() -> Vec<(&'static str, String)> {
    vec![
        ("POST", CHANGE_PASSWORD.to_owned()),
        ("POST", CHANGE_EMAIL.to_owned()),
        ("POST", API_TOKENS.to_owned()),
        ("GET", API_TOKENS.to_owned()),
        ("DELETE", format!("{API_TOKENS}/{SOME_ID}")),
    ]
}

fn request(app: &TestClient, method: &str, uri: &str) -> TestRequest {
    match method {
        "GET" => app.get(uri),
        "POST" => app.post(uri),
        "PATCH" => app.patch(uri),
        "DELETE" => app.delete(uri),
        _ => unreachable!("no helper for {method}"),
    }
}

#[sqlx::test]
async fn every_protected_route_rejects_requests_without_a_valid_token(pool: PgPool) {
    let app = test_app(pool.clone());
    seed_user(&pool, "ada@example.com", PASSWORD).await;
    let valid = login(&app, "ada@example.com", PASSWORD).await;
    let expired = login(&app, "ada@example.com", PASSWORD).await;
    let revoked = login(&app, "ada@example.com", PASSWORD).await;

    // No endpoint expires a token. The table requires expires_at > created_at.
    let expired_hash = tokens::token_hash(&expired);
    sqlx::query(
        "UPDATE auth_tokens
            SET created_at = now() - interval '2 hours',
                expires_at = now() - interval '1 hour'
          WHERE token_hash = $1",
    )
    .bind(expired_hash.as_slice())
    .execute(&pool)
    .await
    .unwrap();
    let res = app.post(LOGOUT).bearer(&revoked).send().await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let res = app.get(ME).bearer(&valid).send().await;
    assert_eq!(res.status(), StatusCode::OK, "the valid token works");

    let cases = [
        ("no header", None),
        (
            "valid token with another scheme",
            Some(format!("Basic {valid}")),
        ),
        ("scheme without a token", Some("Bearer".to_owned())),
        ("unknown token", Some("Bearer not-a-real-token".to_owned())),
        ("expired token", Some(format!("Bearer {expired}"))),
        ("revoked token", Some(format!("Bearer {revoked}"))),
    ];
    for (method, uri) in protected_routes() {
        for (case, authorization) in &cases {
            let mut req = request(&app, method, &uri);
            if let Some(value) = authorization {
                req = req.header(header::AUTHORIZATION, value);
            }
            let res = req.send().await;

            let context = format!("{method} {uri}, {case}");
            assert_eq!(
                res.headers().get(header::WWW_AUTHENTICATE),
                Some(&"Bearer".parse().unwrap()),
                "{context}"
            );
            assert_problem(res, StatusCode::UNAUTHORIZED, &context).await;
        }
    }
}

#[sqlx::test]
async fn session_only_routes_reject_api_tokens_before_reading_the_body(pool: PgPool) {
    let app = test_app(pool.clone());
    let session = token_for(&app, &pool, "ada@example.com").await;
    let api_token = create_api_token(&app, &session, "agent").await["token"]
        .as_str()
        .unwrap()
        .to_owned();

    for (method, uri) in session_only_routes() {
        // An invalid body, so a 403 shows the token is checked first.
        let res = request(&app, method, &uri)
            .bearer(&api_token)
            .json(&json!({ "unknown": true }))
            .send()
            .await;

        let context = format!("{method} {uri}");
        let body = assert_problem(res, StatusCode::FORBIDDEN, &context).await;
        assert_eq!(
            body["detail"], "this action needs a session token",
            "{context}"
        );
        assert_eq!(body["code"], "session_required", "{context}");
    }
}
