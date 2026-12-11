mod common;

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use common::{
    PASSWORD, REGISTER, assert_problem, json_body, login, seed_user, test_app, test_app_with,
};

fn valid_body() -> Value {
    json!({
        "email": "ada@example.com",
        "display_name": "Ada",
        "password": PASSWORD
    })
}

async fn user_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn register_normalizes_input_and_stores_an_argon2id_hash(pool: PgPool) {
    let app = test_app(pool.clone());
    let res = app
        .post(REGISTER)
        .json(&json!({
            "email": "  Ada@Example.COM ",
            "display_name": "  Ada Lovelace  ",
            "password": PASSWORD
        }))
        .send()
        .await;

    assert_eq!(res.status(), StatusCode::CREATED);
    let body = json_body(res).await;

    // Normalized input.
    assert_eq!(body["email"], "ada@example.com");
    assert_eq!(body["display_name"], "Ada Lovelace");
    assert_eq!(body["timezone"], "UTC");
    assert_eq!(body["week_start"], 1);

    let stored: String = sqlx::query_scalar("SELECT password_hash FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();

    assert!(
        stored.starts_with("$argon2id$"),
        "unexpected hash: {stored}"
    );
}

#[sqlx::test]
async fn only_timezone_names_listed_by_postgres_are_accepted(pool: PgPool) {
    let app = test_app(pool.clone());

    for name in [
        "Mars/Olympus_Mons",
        "UTC+3",
        "PST",
        "europe/madrid",
        "",
        "Europe/Ma\u{0}drid",
    ] {
        let mut body = valid_body();
        body["timezone"] = json!(name);
        let res = app.post(REGISTER).json(&body).send().await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, name).await;
    }
    assert_eq!(user_count(&pool).await, 0);

    for (i, name) in ["Etc/GMT+3", "Europe/Madrid", "UTC"]
        .into_iter()
        .enumerate()
    {
        let mut body = valid_body();
        body["email"] = json!(format!("user{i}@example.com"));
        body["timezone"] = json!(name);
        let res = app.post(REGISTER).json(&body).send().await;
        assert_eq!(res.status(), StatusCode::CREATED, "{name}");
        assert_eq!(json_body(res).await["timezone"], name);
    }
}

#[sqlx::test]
async fn duplicate_email_is_a_conflict_even_with_different_case(pool: PgPool) {
    let app = test_app(pool.clone());
    let first = app.post(REGISTER).json(&valid_body()).send().await;
    assert_eq!(first.status(), StatusCode::CREATED);

    let mut second_body = valid_body();
    second_body["email"] = json!(" ADA@example.com ");
    let second = app.post(REGISTER).json(&second_body).send().await;
    let body = assert_problem(second, StatusCode::CONFLICT, "same email, other case").await;
    assert_eq!(body["detail"], "email is already registered");
    assert_eq!(body["code"], "email_taken");
    assert_eq!(user_count(&pool).await, 1);
}

#[sqlx::test]
async fn closed_registration_is_forbidden_before_reading_the_body(pool: PgPool) {
    let app = test_app_with(pool.clone(), [("ZZ_REGISTRATION_OPEN", "false")]);
    seed_user(&pool, "taken@example.com", PASSWORD).await;

    let mut taken_email = valid_body();
    taken_email["email"] = json!("taken@example.com");
    let cases = [
        // A 403 instead of a 422 shows the setting is checked first.
        ("invalid body", json!({ "unknown": true })),
        ("valid body", valid_body()),
        // A 403 instead of a 409 hides that the email is taken.
        ("taken email", taken_email),
    ];

    for (case, body) in cases {
        let res = app.post(REGISTER).json(&body).send().await;
        let problem = assert_problem(res, StatusCode::FORBIDDEN, case).await;
        assert_eq!(problem["detail"], "registration is closed", "{case}");
        assert_eq!(problem["code"], "registration_closed", "{case}");
    }

    assert_eq!(user_count(&pool).await, 1);
    // Closing registration leaves existing users alone.
    login(&app, "taken@example.com", PASSWORD).await;
}

#[sqlx::test]
async fn invalid_payloads_are_rejected_and_nothing_is_stored(pool: PgPool) {
    let app = test_app(pool.clone());

    let cases: Vec<(&str, Value)> = vec![
        (
            "invalid email",
            json!({ "email": "not-an-email", "display_name": "Ada", "password": PASSWORD }),
        ),
        (
            "empty email",
            json!({ "email": "", "display_name": "Ada", "password": PASSWORD }),
        ),
        (
            "empty display name",
            json!({ "email": "a@example.com", "display_name": "", "password": PASSWORD }),
        ),
        (
            "blank display name",
            json!({ "email": "a@example.com", "display_name": "    ", "password": PASSWORD }),
        ),
        (
            "NUL in display name",
            json!({ "email": "a@example.com", "display_name": "A\u{0}da", "password": PASSWORD }),
        ),
        (
            "newline inside display name",
            json!({ "email": "a@example.com", "display_name": "A\nda", "password": PASSWORD }),
        ),
        (
            "display name too long",
            json!({ "email": "a@example.com", "display_name": "a".repeat(255), "password": PASSWORD }),
        ),
        (
            "password too short",
            json!({ "email": "a@example.com", "display_name": "Ada", "password": "short" }),
        ),
        (
            "password too long",
            json!({ "email": "a@example.com", "display_name": "Ada", "password": "p".repeat(129) }),
        ),
        (
            "missing email",
            json!({ "display_name": "Ada", "password": PASSWORD }),
        ),
        (
            "missing password",
            json!({ "email": "a@example.com", "display_name": "Ada" }),
        ),
        (
            "unknown field (typo)",
            json!({ "email": "a@example.com", "display_name": "Ada", "password": PASSWORD, "timzone": "Europe/Madrid" }),
        ),
    ];

    for (name, body) in cases {
        let res = app.post(REGISTER).json(&body).send().await;
        assert_problem(res, StatusCode::UNPROCESSABLE_ENTITY, name).await;
    }

    assert_eq!(user_count(&pool).await, 0);
}

#[sqlx::test]
async fn passwords_at_the_length_limits_are_accepted(pool: PgPool) {
    let app = test_app(pool);

    for (i, len) in [10usize, 128].into_iter().enumerate() {
        let body = json!({
            "email": format!("user{i}@example.com"),
            "display_name": "Ada",
            "password": "p".repeat(len)
        });

        let res = app.post(REGISTER).json(&body).send().await;
        assert_eq!(res.status(), StatusCode::CREATED, "length {len}");
    }
}

#[sqlx::test]
async fn malformed_json_is_client_error(pool: PgPool) {
    let app = test_app(pool.clone());
    let res = app
        .post(REGISTER)
        .raw("application/json", "{ not json".to_owned())
        .send()
        .await;

    assert_problem(res, StatusCode::BAD_REQUEST, "malformed json").await;
    assert_eq!(user_count(&pool).await, 0);
}

#[sqlx::test]
async fn wrong_content_type_is_rejected(pool: PgPool) {
    let app = test_app(pool);
    let res = app
        .post(REGISTER)
        .raw("text/plain", valid_body().to_string())
        .send()
        .await;

    assert_problem(
        res,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "wrong content type",
    )
    .await;
}

#[sqlx::test]
async fn oversized_payload_is_rejected(pool: PgPool) {
    let app = test_app(pool.clone());
    let body = json!({
        "email": "ada@example.com",
        "display_name": "a".repeat(1024 * 1024),
        "password": PASSWORD
    });

    let res = app.post(REGISTER).json(&body).send().await;

    assert_problem(res, StatusCode::PAYLOAD_TOO_LARGE, "oversized payload").await;
    assert_eq!(user_count(&pool).await, 0);
}
