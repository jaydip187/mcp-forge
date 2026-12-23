//! Hosted mode: what it refuses to start with, what it serves, and the
//! guards its executors always have.

use forge_core::{DbConnection, HttpSpec};
use forge_store::pg_test;
use mcp_forge::hosted::{router, startup, HostedArgs};
use serde_json::{json, Map};

const NAME: &str = env!("CARGO_CRATE_NAME");

/// Hosted args for this binary's test database, or `None` without Postgres.
async fn args() -> Option<(HostedArgs, tempfile::NamedTempFile)> {
    // Creates the database and roles.
    pg_test::store(NAME).await?;
    let kek = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(kek.path(), "5b".repeat(32)).unwrap();
    Some((
        HostedArgs {
            database_url: pg_test::url_for(NAME, "forge_app"),
            operator_database_url: pg_test::url_for(NAME, "forge_operator"),
            base_domain: Some("mcp.test".into()),
            kms: Some(format!("local:{}", kek.path().display())),
            public_scheme: "https".into(),
            bootstrap_token: None,
            purge_grace_days: 30,
            ..Default::default()
        },
        kek,
    ))
}

fn err_of(r: anyhow::Result<mcp_forge::hosted::HostedState>) -> String {
    match r {
        Ok(_) => panic!("started"),
        Err(e) => format!("{e:#}"),
    }
}

#[tokio::test]
async fn refuses_without_kms() {
    let Some((mut a, _k)) = args().await else {
        return;
    };
    a.kms = None;
    assert!(err_of(startup::prepare(&a).await).contains("MCP_FORGE_KMS"));
}

#[tokio::test]
async fn refuses_without_base_domain() {
    let Some((mut a, _k)) = args().await else {
        return;
    };
    a.base_domain = None;
    assert!(err_of(startup::prepare(&a).await).contains("MCP_FORGE_BASE_DOMAIN"));
}

#[tokio::test]
async fn refuses_app_role_with_bypassrls() {
    let Some((mut a, _k)) = args().await else {
        return;
    };
    a.database_url = a.operator_database_url.clone();
    let e = err_of(startup::prepare(&a).await);
    assert!(e.contains("bypasses row-level security"), "{e}");
}

#[tokio::test]
async fn refuses_short_bootstrap_token() {
    let Some((mut a, _k)) = args().await else {
        return;
    };
    a.bootstrap_token = Some("short".into());
    assert!(err_of(startup::prepare(&a).await).contains("MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN"));
}

async fn get(app: &axum::Router, path: &str) -> u16 {
    use tower::ServiceExt;
    let req = axum::http::Request::builder()
        .uri(path)
        .header("host", "mcp.test")
        .body(axum::body::Body::empty())
        .unwrap();
    app.clone().oneshot(req).await.unwrap().status().as_u16()
}

#[tokio::test]
async fn serves_only_hosted_routes() {
    let Some((a, _k)) = args().await else { return };
    let app = router(startup::prepare(&a).await.unwrap());
    assert_eq!(get(&app, "/healthz").await, 200);
    assert_eq!(get(&app, "/livez").await, 200);
    for p in ["/api/projects", "/index.html", "/api/login"] {
        assert_eq!(get(&app, p).await, 404, "{p}");
    }
    // Tenants' people sign in from here.
    assert_eq!(get(&app, "/").await, 302);
    assert_eq!(get(&app, "/login").await, 200);
    // The OAuth server and sign-in are per tenant: nothing on the bare base domain.
    for p in [
        "/.well-known/oauth-authorization-server",
        "/oauth/authorize",
        "/auth/login",
    ] {
        assert_eq!(get(&app, p).await, 404, "{p}");
    }
}

#[tokio::test]
async fn egress_is_always_guarded() {
    let Some((a, _k)) = args().await else { return };
    let state = startup::prepare(&a).await.unwrap();
    let spec: HttpSpec = serde_json::from_value(json!({
        "method": "GET", "base_url": "http://127.0.0.1:9", "path_template": "/x"
    }))
    .unwrap();
    let e = state
        .exec
        .http
        .execute(&spec, None, &Map::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("not allowed"), "{e}");
}

#[tokio::test]
async fn sqlite_driver_refused_in_hosted_executor() {
    let Some((a, _k)) = args().await else { return };
    let state = startup::prepare(&a).await.unwrap();
    for driver in ["sqlite", "duckdb"] {
        let conn: DbConnection = serde_json::from_value(json!({
            "id": uuid::Uuid::new_v4(), "project_id": uuid::Uuid::new_v4(), "name": "local",
            "driver": driver, "dsn_ref": "sealed:db", "access_mode": "read_only",
            "row_limit": 10, "timeout_ms": 1000, "max_affected_rows": 0, "allow_ddl": false,
            "table_allowlist": [], "column_masks": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let e = state
            .exec
            .sql
            .pool_for(&conn)
            .await
            .err()
            .unwrap()
            .to_string();
        assert_eq!(e, "this database driver isn't available in hosted mode");
    }
}

async fn health(app: &axum::Router) -> serde_json::Value {
    use tower::ServiceExt;
    let req = axum::http::Request::builder()
        .uri("/healthz")
        .header("host", "mcp.test")
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 200);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 16)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn healthz_reports_redis() {
    let Some((mut a, _k)) = args().await else {
        return;
    };
    let app = router(startup::prepare(&a).await.unwrap());
    assert_eq!(health(&app).await["redis"], "off");
    // Unreachable Redis: still healthy, reported degraded.
    a.redis_url = Some("redis://127.0.0.1:1".into());
    let app = router(startup::prepare(&a).await.unwrap());
    let h = health(&app).await;
    assert_eq!(
        (h["status"].as_str(), h["redis"].as_str()),
        (Some("ok"), Some("degraded")),
        "{h}"
    );
    a.redis_url = Some("not a url".into());
    let err = startup::prepare(&a).await.err().expect("bad URL refused");
    assert!(err.to_string().contains("MCP_FORGE_REDIS_URL"), "{err}");
}
