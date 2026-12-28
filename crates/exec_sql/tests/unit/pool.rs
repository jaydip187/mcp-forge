use super::*;

/// SQL that agents write holds real values, and sqlx logs a slow statement
/// in full unless told not to.
#[tokio::test]
async fn statements_are_never_logged() {
    for (driver, dsn) in [
        ("sqlite", "shop.db"),
        ("postgres", "postgres://a:b@db.test/shop"),
        ("mysql", "mysql://a:b@db.test/shop"),
    ] {
        let conn: DbConnection = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::nil(), "project_id": uuid::Uuid::nil(), "name": "db", "driver": driver,
            "dsn_ref": "env:DB", "access_mode": "read_only", "row_limit": 1, "timeout_ms": 1000,
            "max_affected_rows": 1, "allow_ddl": false, "table_allowlist": [], "column_masks": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let options = match build_pool(&conn, dsn, false).unwrap() {
            DbPool::Sqlite(p) => format!("{:?}", p.connect_options()),
            DbPool::Postgres(p) => format!("{:?}", p.connect_options()),
            DbPool::Mysql(p) => format!("{:?}", p.connect_options()),
            _ => unreachable!(),
        };
        for level in ["statements_level: Off", "slow_statements_level: Off"] {
            assert!(
                options.contains(&format!(" {level}")),
                "{driver}: {options}"
            );
        }
    }
}
