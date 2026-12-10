//! Bundles checked against a tenant's policy before import.

use std::collections::BTreeSet;

use forge_core::{AuthConfigInput, DbConnectionInput, EgressMode, TenantPolicy, ToolKind};
use forge_hosted::policy::{check_bundle, PolicyError};
use forge_store::BundleTool;
use serde_json::{json, Value};

fn auth(name: &str, secret: &str) -> AuthConfigInput {
    serde_json::from_value(
        json!({ "name": name, "kind": { "type": "bearer" }, "secret_ref": secret }),
    )
    .unwrap()
}

fn conn(name: &str, driver: &str, mode: &str) -> DbConnectionInput {
    serde_json::from_value(
        json!({ "name": name, "driver": driver, "dsn_ref": "env:DB_URL", "access_mode": mode }),
    )
    .unwrap()
}

fn http_tool(name: &str, base: &str, auth: Option<&str>) -> BundleTool {
    BundleTool {
        input: serde_json::from_value(json!({
            "name": name, "description": "d",
            "kind": { "type": "http", "method": "GET", "base_url": base, "path_template": "/" }
        }))
        .unwrap(),
        auth: auth.map(str::to_owned),
        connection: None,
        key: None,
        overridable: None,
    }
}

fn sql_tool(name: &str, mode: Value, connection: &str) -> BundleTool {
    BundleTool {
        input: serde_json::from_value(json!({
            "name": name, "description": "d",
            "kind": { "type": "sql", "connection_id": uuid::Uuid::nil(), "mode": mode }
        }))
        .unwrap(),
        auth: None,
        connection: Some(connection.to_owned()),
        key: None,
        overridable: None,
    }
}

fn db_policy() -> TenantPolicy {
    let mut p = TenantPolicy::default();
    p.capabilities.db_connections = true;
    p
}

fn messages(e: &[PolicyError]) -> Vec<String> {
    e.iter()
        .map(|e| format!("{}: {}", e.path, e.message))
        .collect()
}

#[test]
fn rejects_local_drivers_and_full_access() {
    let mut conns = vec![
        conn("lite", "sqlite", "read_only"),
        conn("duck", "duckdb", "read_only"),
        conn("pg", "postgres", "full_access"),
    ];
    let e = check_bundle(&mut [], &mut conns, &mut [], &db_policy(), &BTreeSet::new()).unwrap_err();
    let m = messages(&e);
    assert!(
        m.contains(
            &"db_connections[0].driver: this database driver isn't available in hosted mode"
                .to_string()
        ),
        "{m:?}"
    );
    assert!(
        m.iter().any(|x| x.starts_with("db_connections[1].driver")),
        "{m:?}"
    );
    assert!(
        m.contains(
            &"db_connections[2].access_mode: full_access isn't allowed for tenants".to_string()
        ),
        "{m:?}"
    );
}

#[test]
fn rewrites_refs_to_sealed() {
    let mut auths = vec![
        auth("a", "env:STRIPE_KEY"),
        auth("b", "keyring:STRIPE_KEY"),
        auth("c", "sealed:OTHER"),
    ];
    let mut conns = vec![conn("db", "postgres", "read_only")];
    let mut tools = vec![
        http_tool("t1", "https://api.stripe.com", Some("a")),
        http_tool("t2", "https://api.stripe.com", Some("c")),
    ];
    let set = BTreeSet::from(["OTHER".to_string()]);
    let r = check_bundle(&mut auths, &mut conns, &mut tools, &db_policy(), &set).unwrap();
    assert_eq!(auths[0].secret_ref.as_str(), "sealed:STRIPE_KEY");
    assert_eq!(auths[1].secret_ref.as_str(), "sealed:STRIPE_KEY");
    assert_eq!(conns[0].dsn_ref.as_str(), "sealed:DB_URL");
    assert_eq!(r.secrets_to_provide, ["DB_URL", "OTHER", "STRIPE_KEY"]);
    // t1's secret isn't set; t2's is.
    assert_eq!(r.needs_setup, ["t1"]);
    assert!(!tools[0].input.enabled);
    assert!(tools[1].input.enabled);
}

#[test]
fn allowlist_checks_base_url_hosts() {
    let mut p = TenantPolicy::default();
    p.egress.mode = EgressMode::Allowlist;
    p.egress.hosts = vec!["api.stripe.com".into(), "*.example.com".into()];
    let mut ok = vec![
        http_tool("a", "https://api.stripe.com/v1", None),
        http_tool("b", "https://eu.example.com", None),
        http_tool("c", "https://API.Stripe.com:443", None),
    ];
    assert!(check_bundle(&mut [], &mut [], &mut ok, &p, &BTreeSet::new()).is_ok());
    let mut bad = vec![
        http_tool("a", "https://evil.com", None),
        http_tool("b", "https://example.com", None),
        http_tool("c", "https://api.stripe.com.evil.com", None),
    ];
    let e = check_bundle(&mut [], &mut [], &mut bad, &p, &BTreeSet::new()).unwrap_err();
    assert_eq!(e.len(), 3, "{:?}", messages(&e));
    assert!(e[0].message.contains("evil.com"), "{:?}", messages(&e));
    // Public mode allows any public host.
    let mut any = vec![http_tool("a", "https://evil.com", None)];
    assert!(check_bundle(
        &mut [],
        &mut [],
        &mut any,
        &TenantPolicy::default(),
        &BTreeSet::new()
    )
    .is_ok());
}

#[test]
fn capabilities_gate_db_and_run_sql() {
    let none = TenantPolicy::default();
    let mut conns = vec![conn("db", "postgres", "read_only")];
    let e = check_bundle(&mut [], &mut conns, &mut [], &none, &BTreeSet::new()).unwrap_err();
    assert!(
        messages(&e)[0].contains("database connections aren't enabled"),
        "{:?}",
        messages(&e)
    );

    let mut conns = vec![conn("db", "postgres", "curated_write")];
    let e = check_bundle(&mut [], &mut conns, &mut [], &db_policy(), &BTreeSet::new()).unwrap_err();
    assert!(
        messages(&e)[0].contains("curated_write"),
        "{:?}",
        messages(&e)
    );
    let mut write = db_policy();
    write.capabilities.curated_write = true;
    assert!(check_bundle(&mut [], &mut conns, &mut [], &write, &BTreeSet::new()).is_ok());

    let mut conns = vec![conn("db", "postgres", "read_only")];
    let mut tools = vec![sql_tool("explore", json!({ "type": "run_sql" }), "db")];
    let e = check_bundle(
        &mut [],
        &mut conns,
        &mut tools,
        &db_policy(),
        &BTreeSet::new(),
    )
    .unwrap_err();
    assert!(
        messages(&e)[0].starts_with("tools[0]"),
        "{:?}",
        messages(&e)
    );
    let mut sql = db_policy();
    sql.capabilities.run_sql = true;
    assert!(check_bundle(&mut [], &mut conns, &mut tools, &sql, &BTreeSet::new()).is_ok());
    assert!(matches!(tools[0].input.kind, ToolKind::Sql(_)));
}

fn auth_code(name: &str, host: &str) -> AuthConfigInput {
    serde_json::from_value(json!({
        "name": name,
        "kind": {
            "type": "oauth2_authorization_code",
            "auth_url": format!("https://{host}/authorize"),
            "token_url": format!("https://{host}/token"),
            "client_id": "cid"
        },
        "secret_ref": "env:GH_SECRET"
    }))
    .unwrap()
}

#[test]
fn auth_code_allowed_hosted_within_allowlist() {
    // Public egress: allowed.
    let mut auths = vec![auth_code("gh", "github.com")];
    assert!(check_bundle(
        &mut auths,
        &mut [],
        &mut [],
        &TenantPolicy::default(),
        &BTreeSet::new()
    )
    .is_ok());
    // Allowlist: both endpoints must be on it.
    let mut p = TenantPolicy::default();
    p.egress.mode = EgressMode::Allowlist;
    p.egress.hosts = vec!["github.com".into()];
    let mut ok = vec![auth_code("gh", "github.com")];
    assert!(check_bundle(&mut ok, &mut [], &mut [], &p, &BTreeSet::new()).is_ok());
    let mut bad = vec![auth_code("gh", "login.evil.com")];
    let e = check_bundle(&mut bad, &mut [], &mut [], &p, &BTreeSet::new()).unwrap_err();
    let m = messages(&e);
    assert_eq!(e.len(), 2, "{m:?}");
    assert!(m.iter().any(|x| x.contains("auth_url")), "{m:?}");
    assert!(m.iter().any(|x| x.contains("token_url")), "{m:?}");
}

#[test]
fn token_exchange_url_must_be_allowed() {
    let mut p = TenantPolicy::default();
    p.egress.mode = EgressMode::Allowlist;
    p.egress.hosts = vec!["sts.example.com".into()];
    let ex = |host: &str| -> AuthConfigInput {
        serde_json::from_value(json!({
            "name": "sts",
            "kind": {
                "type": "oauth2_token_exchange",
                "token_url": format!("https://{host}/token"),
                "client_id": "cid"
            },
            "secret_ref": "env:STS"
        }))
        .unwrap()
    };
    let mut ok = vec![ex("sts.example.com")];
    assert!(check_bundle(&mut ok, &mut [], &mut [], &p, &BTreeSet::new()).is_ok());
    let mut bad = vec![ex("sts.evil.com")];
    let e = check_bundle(&mut bad, &mut [], &mut [], &p, &BTreeSet::new()).unwrap_err();
    assert_eq!(e.len(), 1, "{:?}", messages(&e));
    assert!(e[0].path.ends_with("kind.token_url"), "{:?}", messages(&e));
}

#[test]
fn self_service_database_tools_need_db_connections() {
    use forge_hosted::policy::check_self_service;
    let nosql = BundleTool {
        input: serde_json::from_value(json!({
            "name": "get", "description": "d",
            "kind": { "type": "nosql", "connection_id": uuid::Uuid::nil(),
                      "operation": "get", "target": "k" }
        }))
        .unwrap(),
        auth: None,
        connection: Some("kv".into()),
        key: None,
        overridable: None,
    };
    let sql = sql_tool(
        "w",
        json!({ "type": "query", "sql": "UPDATE t SET a = 1", "params": [] }),
        "main",
    );
    let tools = [sql, nosql];
    // HTTP tools only: SQL and NoSQL tools on an existing connection are
    // refused, so no tenant writes its own queries without db_connections.
    let caps = forge_core::Capabilities {
        http_tools: true,
        ..Default::default()
    };
    let errs = messages(&check_self_service(&[], &tools, &caps));
    assert_eq!(
        errs,
        vec![
            "tools[0]: needs the db_connections capability; ask your provider",
            "tools[1]: needs the db_connections capability; ask your provider",
        ]
    );
    // Connections only: the database tools are fine.
    let caps = forge_core::Capabilities {
        db_connections: true,
        ..Default::default()
    };
    assert!(check_self_service(&[], &tools, &caps).is_empty());
}

#[test]
fn single_items_are_checked_with_their_own_paths() {
    use forge_hosted::policy::{check_auth_config, check_connection, check_sealed, check_tool};
    let mut p = TenantPolicy::default();
    p.egress.mode = EgressMode::Allowlist;
    p.egress.hosts = vec!["api.example.com".into()];
    let far = http_tool("far", "https://evil.example.net", None);
    let e = check_tool(&far.input, &p, "");
    assert_eq!(
        messages(&e),
        ["kind.base_url: evil.example.net isn't on this workspace's egress allowlist"]
    );
    let e = check_tool(&far.input, &p, "operations[2]");
    assert_eq!(e[0].path, "operations[2].kind.base_url");
    assert!(check_tool(
        &http_tool("near", "https://api.example.com", None).input,
        &p,
        ""
    )
    .is_empty());

    let cc: AuthConfigInput = serde_json::from_value(json!({
        "name": "cc", "secret_ref": "sealed:CC",
        "kind": { "type": "oauth2_client_credentials", "token_url": "https://evil.example.net/t", "client_id": "x" }
    }))
    .unwrap();
    assert_eq!(check_auth_config(&cc, &p, "")[0].path, "kind.token_url");

    // A whole connection refused is reported on its driver.
    let e = check_connection(
        &conn("pg", "postgres", "read_only"),
        &TenantPolicy::default(),
        "",
    );
    assert_eq!(e[0].path, "driver");
    let e = check_connection(&conn("pg", "postgres", "curated_write"), &db_policy(), "");
    assert_eq!(e[0].path, "access_mode");

    assert!(check_sealed("sealed:GH", "secret_ref").is_none());
    let e = check_sealed("env:GH", "secret_ref").unwrap();
    assert_eq!(e.path, "secret_ref");
    assert!(!e.message.contains("GH"), "{}", e.message);
}
