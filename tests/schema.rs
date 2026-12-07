use sqlx::PgPool;

#[sqlx::test]
async fn display_name_rejects_control_characters(pool: PgPool) {
    let insert = "INSERT INTO users (email, display_name, password_hash)
                  VALUES ($1, $2, 'hash')";

    for (i, name) in ["A\nda", "A\u{7}da", "A\u{7f}da", "A\u{85}da"]
        .into_iter()
        .enumerate()
    {
        let err = sqlx::query(insert)
            .bind(format!("{i}@example.com"))
            .bind(name)
            .execute(&pool)
            .await
            .unwrap_err();
        assert!(
            err.as_database_error().unwrap().is_check_violation(),
            "{name:?}: {err}"
        );
    }
}
