mod common;

use std::time::Duration;

use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use zeitzeit::auth::tokens;

use common::{
    API_TOKENS, ME, PASSWORD, TestClient, assert_problem, create_api_token, fixture_hash,
    json_body, login, seed_user, test_app, token_for,
};

fn timestamp(value: &Value) -> DateTime<Utc> {
    value.as_str().unwrap().parse().unwrap()
}

async fn me_status(app: &TestClient, token: &str) -> StatusCode {
    app.get(ME).bearer(token).send().await.status()
}

/// Lists API tokens and returns their names and the next cursor.
async fn list_names(app: &TestClient, session: &str, query: &str) -> (Vec<String>, Option<String>) {
    let res = app
        .get(&format!("{API_TOKENS}?{query}"))
        .bearer(session)
        .send()
        .await;
    assert_eq!(res.status(), StatusCode::OK, "listing with {query:?}");

    let body = json_body(res).await;
    let names = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    (names, body["next_cursor"].as_str().map(str::to_owned))
}

async fn api_token_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM auth_tokens WHERE kind = 'api'")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn created_token_works_as_bearer_and_expires_after_the_given_days(pool: PgPool) {
    let app = test_app(pool.clone());
    let session = token_for(&app, &pool, "ada@example.com").await;

    for (body, days) in [
        (json!({ "name": "  laptop cli  " }), 365),
        (json!({ "name": "laptop cli", "expires_in_days": 1 }), 1),
    ] {
        let res = app
            .post(API_TOKENS)
            .bearer(&session)
            .json(&body)
            .send()
            .await;
        assert_eq!(res.status(), StatusCode::CREATED, "{body}");
        let created = json_body(res).await;

        assert_eq!(created["name"], "laptop cli");
        assert!(created["id"].is_string());
        let lifetime = timestamp(&created["expires_at"]) - timestamp(&created["created_at"]);
        assert_eq!(lifetime, TimeDelta::days(days), "{body}");

        let token = created["token"].as_str().unwrap();
        assert_eq!(me_status(&app, token).await, StatusCode::OK, "{body}");
    }
}

#[sqlx::test]
async fn invalid_token_requests_are_rejected_and_not_stored(pool: PgPool) {
    let app = test_app(pool.clone());
    let session = token_for(&app, &pool, "ada@example.com").await;

    let cases = [
        ("missing name", json!({})),
        ("blank name", json!({ "name": "   " })),
        ("name too long", json!({ "name": "a".repeat(101) })),
        ("control character", json!({ "name": "lap\ntop" })),
        ("unknown field", json!({ "name": "cli", "scope": "all" })),
        ("zero days", json!({ "name": "cli", "expires_in_days": 0 })),
        (
            "negative days",
            json!({ "name": "cli", "expires_in_days": -1 }),
        ),
        (
            "over a year",
            json!({ "name": "cli", "expires_in_days": 366 }),
        ),
        (
            "null days",
            json!({ "name": "cli", "expires_in_days": null }),
        ),
    ];
    for (case, body) in cases {
        let res = app
            .post(API_TOKENS)
            .bearer(&session)
            .json(&body)
            .send()
            .await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, case).await;
    }

    assert_eq!(api_token_count(&pool).await, 0);
}

#[sqlx::test]
async fn list_pages_through_own_active_api_tokens_newest_first(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    for name in ["first", "second", "third", "revoked", "expired"] {
        create_api_token(&app, &ada, name).await;
    }
    create_api_token(&app, &bob, "bob's").await;
    sqlx::query("UPDATE auth_tokens SET revoked_at = now() WHERE name = 'revoked'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE auth_tokens
            SET created_at = now() - interval '2 days',
                expires_at = now() - interval '1 day'
          WHERE name = 'expired'",
    )
    .execute(&pool)
    .await
    .unwrap();

    // Ada's session token is not listed either.
    let (first, cursor) = list_names(&app, &ada, "limit=2").await;
    assert_eq!(first, ["third", "second"]);

    let cursor = cursor.expect("a second page");
    let (second, cursor) = list_names(&app, &ada, &format!("limit=2&cursor={cursor}")).await;
    assert_eq!(second, ["first"]);
    assert_eq!(cursor, None);
}

#[sqlx::test]
async fn revoke_ends_the_token_and_only_finds_own_active_api_tokens(pool: PgPool) {
    let app = test_app(pool.clone());
    let ada = token_for(&app, &pool, "ada@example.com").await;
    let bob = token_for(&app, &pool, "bob@example.com").await;
    let created = create_api_token(&app, &ada, "agent").await;
    let api_token = created["token"].as_str().unwrap();
    let uri = format!("{API_TOKENS}/{}", created["id"].as_str().unwrap());

    let res = app.delete(&uri).bearer(&bob).send().await;
    let foreign = assert_problem(res, StatusCode::NOT_FOUND, "another user's token").await;
    assert_eq!(me_status(&app, api_token).await, StatusCode::OK);

    let session_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM auth_tokens WHERE token_hash = $1")
            .bind(tokens::token_hash(&ada).as_slice())
            .fetch_one(&pool)
            .await
            .unwrap();
    let res = app
        .delete(&format!("{API_TOKENS}/{session_id}"))
        .bearer(&ada)
        .send()
        .await;
    let session = assert_problem(res, StatusCode::NOT_FOUND, "a session token").await;
    assert_eq!(session, foreign, "a session id looks like a missing one");
    assert_eq!(me_status(&app, &ada).await, StatusCode::OK);

    let res = app.delete(&uri).bearer(&ada).send().await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(me_status(&app, api_token).await, StatusCode::UNAUTHORIZED);

    let res = app.delete(&uri).bearer(&ada).send().await;
    assert_problem(res, StatusCode::NOT_FOUND, "second revoke").await;
}

#[sqlx::test]
async fn a_session_revoked_by_a_password_change_cannot_create_a_token(pool: PgPool) {
    let app = test_app(pool.clone());
    let user_id = seed_user(&pool, "ada@example.com", PASSWORD).await;
    let racing = login(&app, "ada@example.com", PASSWORD).await;
    let kept = login(&app, "ada@example.com", PASSWORD).await;

    // Stands in for a password change from the `kept` session that has
    // revoked the other tokens but not committed yet.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
        .bind(user_id)
        .bind(fixture_hash("a brand new passphrase"))
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE auth_tokens SET revoked_at = now()
          WHERE user_id = $1 AND token_hash <> $2",
    )
    .bind(user_id)
    .bind(tokens::token_hash(&kept).as_slice())
    .execute(&mut *tx)
    .await
    .unwrap();

    // The extractor still sees the session as active, so the request reaches
    // the insert and waits for the row lock.
    let request = tokio::spawn(async move {
        app.post(API_TOKENS)
            .bearer(&racing)
            .json(&json!({ "name": "agent" }))
            .send()
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                 SELECT FROM pg_locks l JOIN pg_stat_activity a USING (pid)
                  WHERE NOT l.granted AND a.datname = current_database())",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
        {
            assert!(
                !request.is_finished(),
                "the request finished without waiting on the row lock"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the request waits on the row lock");
    tx.commit().await.unwrap();

    let res = request.await.unwrap();
    let body = assert_problem(res, StatusCode::UNAUTHORIZED, "racing request").await;
    assert!(body.get("token").is_none());
    assert_eq!(api_token_count(&pool).await, 0);
}
