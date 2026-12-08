use sqlx::PgPool;

/// Asserts that inserting a user with each display name violates a CHECK.
async fn assert_display_names_rejected(pool: &PgPool, names: &[&str]) {
    for (i, name) in names.iter().enumerate() {
        let err = sqlx::query(
            "INSERT INTO users (email, display_name, password_hash)
             VALUES ($1, $2, 'hash')",
        )
        .bind(format!("{i}@example.com"))
        .bind(name)
        .execute(pool)
        .await
        .unwrap_err();
        assert!(
            err.as_database_error().unwrap().is_check_violation(),
            "{name:?}: {err}"
        );
    }
}

#[sqlx::test]
async fn display_name_rejects_control_characters(pool: PgPool) {
    assert_display_names_rejected(&pool, &["A\nda", "A\u{7}da", "A\u{7f}da", "A\u{85}da"]).await;
}

#[sqlx::test]
async fn display_name_must_be_stored_trimmed(pool: PgPool) {
    assert_display_names_rejected(&pool, &[" Ada", "Ada ", "   "]).await;
}
