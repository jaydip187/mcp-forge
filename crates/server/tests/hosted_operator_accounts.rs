mod hosted_common;

use std::io::Write;
use std::process::{Command, Stdio};

use forge_store::{key_hash, pg_test, StoreError, OPERATOR_SCOPES};
use hosted_common::Hosted;
use mcp_forge::login::hash_password;

const DB: &str = env!("CARGO_CRATE_NAME");

#[tokio::test]
async fn operator_identity() {
    let Some(h) = Hosted::start(DB, false).await else {
        return;
    };
    let store = h.state.store.operator();
    let pool = pg_test::operator_pool(&h.state.store);
    let phc = hash_password("first password");
    let other_phc = hash_password("second password");
    let scopes = vec!["tenants:read".to_owned()];
    let a = store.create_operator("Casey", &phc, &scopes).await.unwrap();
    assert_eq!(a.username, "Casey");
    assert_eq!(a.scopes, scopes);
    assert!(!a.disabled);
    assert!(matches!(
        store.create_operator("casey", &other_phc, &scopes).await,
        Err(StoreError::Conflict(_))
    ));
    for invalid in [
        vec![],
        vec!["unknown".into()],
        vec!["tenants:read".into(), "tenants:read".into()],
    ] {
        assert!(matches!(
            store.create_operator("sam", &phc, &invalid).await,
            Err(StoreError::Validation(_))
        ));
    }
    let id = a.id.to_string();
    let password_matches = |expected: String| {
        sqlx::query_scalar::<_, bool>(
            "SELECT password_hash = $1 FROM operator_accounts WHERE id = $2",
        )
        .bind(expected)
        .bind(&id)
        .fetch_one(pool)
    };
    assert!(password_matches(phc.clone()).await.unwrap());
    let sam = store.create_operator("sam", &phc, &scopes).await.unwrap();
    let status = |name: &'static str| {
        sqlx::query_as::<_, (bool, i64)>(
            "SELECT disabled, count(s.session_hash) FROM operator_accounts a
             LEFT JOIN operator_sessions s ON s.operator_id = a.id
             WHERE username = $1 GROUP BY disabled",
        )
        .bind(name)
        .fetch_one(pool)
    };
    for (key, owner) in [
        ("a", id.clone()),
        ("b", id.clone()),
        ("c", sam.id.to_string()),
    ] {
        sqlx::query("INSERT INTO operator_sessions (session_hash, operator_id) VALUES ($1, $2)")
            .bind(key_hash(key))
            .bind(owner)
            .execute(pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO operator_backoff (key, failures, last_failure_at)
         VALUES ('user:casey', 6, now())",
    )
    .execute(pool)
    .await
    .unwrap();
    store.reset_operator("CASEY", &other_phc).await.unwrap();
    assert!(password_matches(other_phc).await.unwrap());
    assert_eq!(status("Casey").await.unwrap(), (false, 0));
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT FROM operator_backoff WHERE key = 'user:casey')"
    )
    .fetch_one(pool)
    .await
    .unwrap());
    assert_eq!(status("sam").await.unwrap(), (false, 1));
    store.disable_operator("SAM").await.unwrap();
    assert_eq!(status("sam").await.unwrap(), (true, 0));
    assert!(matches!(
        store.reset_operator("missing", &phc).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store.disable_operator("missing").await,
        Err(StoreError::NotFound(_))
    ));

    for table in ["operator_accounts", "operator_sessions", "operator_backoff"] {
        let err = sqlx::query(&format!("SELECT * FROM {table}"))
            .execute(pg_test::app_pool(&h.state.store))
            .await
            .unwrap_err();
        assert_eq!(
            err.as_database_error().unwrap().code().as_deref(),
            Some("42501")
        );
    }
}

#[tokio::test]
async fn local_operator_commands() {
    let Some(h) = Hosted::start(DB, false).await else {
        return;
    };
    let pool = pg_test::operator_pool(&h.state.store);
    let dir = tempfile::tempdir().unwrap();
    let url = pg_test::url_for(DB, "forge_operator").unwrap();
    let run = |args: &[&str], password: Option<&str>, env_url: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mcp-forge"));
        cmd.env("MCP_FORGE_DATA_DIR", dir.path())
            .env_remove("MCP_FORGE_DATABASE_URL")
            .env_remove("MCP_FORGE_OPERATOR_DATABASE_URL")
            .arg("operator")
            .args(args);
        if let Some(url) = env_url {
            cmd.env("MCP_FORGE_OPERATOR_DATABASE_URL", url);
        }
        if password.is_some() {
            cmd.arg("--password-stdin");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(password) = password {
            writeln!(child.stdin.take().unwrap(), "{password}").unwrap();
        }
        let out = child.wait_with_output().unwrap();
        for buf in [out.stderr, out.stdout] {
            let output = String::from_utf8_lossy(&buf);
            assert!(!output.contains("$argon2"));
            if let Some(pw) = password {
                assert!(!output.contains(pw));
            }
        }
        out.status.success()
    };
    let mut file = serde_json::json!({
        "version": 1, "database_url": pg_test::url_for(DB, "forge_app"),
        "operator_database_url": url, "kms": "", "base_domain": "mcp.test",
        "public_scheme": "https", "ui": "console", "default_tenant": "home",
        "upgraded_at": "2026-01-01T00:00:00Z", "upgraded_from": "local"
    });
    let path = dir.path().join("hosted.json");
    std::fs::write(&path, file.to_string()).unwrap();
    let password = Some("test passphrase");
    assert!(!run(&["add", "invalid"], password, None));
    assert!(!run(
        &["add", "invalid", "--admin", "--scope", "tenants:read"],
        password,
        None
    ));
    assert!(!run(&["add", "bad name", "--admin"], password, None));
    assert!(!run(&["add", "shortpw", "--admin"], Some("tiny"), None));
    assert!(run(&["add", "chief", "--admin"], password, None));
    let scopes = |name: &'static str| {
        sqlx::query_scalar::<_, Vec<String>>(
            "SELECT scopes FROM operator_accounts WHERE username = $1",
        )
        .bind(name)
        .fetch_one(pool)
    };
    assert_eq!(scopes("chief").await.unwrap(), OPERATOR_SCOPES);
    file["operator_database_url"] = "invalid".into();
    std::fs::write(&path, file.to_string()).unwrap();
    assert!(run(
        &[
            "add",
            "reader",
            "--scope",
            "tenants:read",
            "--scope",
            "calls:read"
        ],
        password,
        Some(&url)
    ));
    assert_eq!(
        scopes("reader").await.unwrap(),
        ["tenants:read", "calls:read"]
    );
    assert!(run(
        &["passwd", "Reader"],
        Some("new test passphrase"),
        Some(&url)
    ));
    assert!(run(&["disable", "reader"], None, Some(&url)));
    let (phc, disabled): (String, bool) = sqlx::query_as(
        "SELECT password_hash, disabled FROM operator_accounts WHERE username = 'reader'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(disabled);
    assert!(forge_hosted::password::verify_password(
        "new test passphrase",
        Some(&phc)
    ));
}
