//! Upgrading a self-hosted install into a hosted tenant, against a real
//! Postgres (skipped without `MCP_FORGE_PG_ADMIN_URL`). Each test uses its
//! own database; the shared `forge_app` / `forge_operator` roles keep their
//! test password (`forge_test`), so the tests use them as they are.

use std::path::Path;
use std::str::FromStr;

use forge_core::{ProjectInput, SecretCtx, SecretRef, SecretResolver};
use forge_store::{ApiKeyInput, BundleParts, ConflictPolicy, Store};
use mcp_forge::hosted::state_file;
use mcp_forge::hosted::{startup, HostedArgs};
use mcp_forge::upgrade::{self, ExistingRoles, StepId, UpgradeInput};
use sqlx::postgres::PgConnectOptions;
use sqlx::ConnectOptions;
use uuid::Uuid;

fn admin_url() -> Option<String> {
    let u = std::env::var("MCP_FORGE_PG_ADMIN_URL")
        .ok()
        .filter(|u| !u.is_empty());
    if u.is_none() {
        eprintln!("skipped: MCP_FORGE_PG_ADMIN_URL is not set");
    }
    u
}

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..10])
}

fn input(admin: &str, database: &str) -> UpgradeInput {
    UpgradeInput {
        superuser_url: admin.to_owned(),
        database: database.to_owned(),
        public_scheme: "http".into(),
        public_host: "localhost".into(),
        tenant_slug: uniq("up"),
        tenant_name: "Upgraded".into(),
        existing_roles: ExistingRoles::Use {
            app_password: "forge_test".into(),
            operator_password: "forge_test".into(),
        },
        fail_at: None,
    }
}

async fn admin_conn(admin: &str) -> sqlx::PgConnection {
    PgConnectOptions::from_str(admin)
        .unwrap()
        .connect()
        .await
        .unwrap()
}

async fn database_exists(admin: &str, db: &str) -> bool {
    let mut c = admin_conn(admin).await;
    let n: Option<i32> = sqlx::query_scalar("SELECT 1 FROM pg_database WHERE datname = $1")
        .bind(db)
        .fetch_optional(&mut c)
        .await
        .unwrap();
    n.is_some()
}

async fn drop_database(admin: &str, db: &str) {
    let mut c = admin_conn(admin).await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
        .execute(&mut c)
        .await
        .unwrap();
}

/// A self-hosted project from a `tools.yaml` text.
async fn project(local: &Store, slug: &str, yaml: &str) -> Uuid {
    let lt = local.local();
    let p = lt
        .create_project(&ProjectInput {
            name: slug.to_uppercase(),
            slug: Some(slug.into()),
        })
        .await
        .unwrap();
    let b = mcp_forge::bundle::parse_bundle(yaml).unwrap();
    lt.import_bundle_parts(
        p.id,
        &BundleParts {
            auths: &b.auth_configs,
            conns: &b.db_connections,
            tools: &b.tools,
            resources: &b.resources,
            prompts: &b.prompts,
        },
        ConflictPolicy::Fail,
        false,
    )
    .await
    .unwrap();
    p.id
}

fn http_tool(name: &str, auth: &str) -> String {
    format!(
        "  - name: {name}\n    auth: {auth}\n    kind: {{ type: http, method: GET, base_url: \"https://example.com\", path_template: \"/\" }}\n"
    )
}

/// Hosted state on the upgraded database, from the written `hosted.json`.
async fn hosted_state(dir: &Path) -> mcp_forge::hosted::HostedState {
    let f = state_file::load(dir).unwrap().expect("hosted.json written");
    let mut args = HostedArgs::default();
    state_file::apply(&mut args, &f);
    startup::prepare(&args).await.unwrap()
}

#[tokio::test]
async fn upgrade_carries_projects() {
    let Some(admin) = admin_url() else { return };
    let dir = tempfile::tempdir().unwrap();
    let local = Store::open(dir.path()).await.unwrap();
    let set = uniq("UPG_SET_");
    let unset = uniq("UPG_UNSET_");
    let dsn = uniq("UPG_DSN_");
    std::env::set_var(&set, "token-value");
    std::env::set_var(&dsn, "postgres://u:p@db.example.com/shop");
    let crm = project(
        &local,
        "crm",
        &format!(
            "version: 1\nauth_configs:\n  - name: api\n    kind: {{ type: bearer }}\n    secret_ref: env:{set}\n  - name: gone\n    kind: {{ type: bearer }}\n    secret_ref: env:{unset}\ntools:\n{}{}",
            http_tool("ping", "api"),
            http_tool("broken", "gone")
        ),
    )
    .await;
    let shop = project(
        &local,
        "shop",
        &format!(
            "version: 1\ndb_connections:\n  - name: shop\n    driver: postgres\n    dsn_ref: env:{dsn}\ntools:\n  - name: tables\n    connection: shop\n    kind: {{ type: sql, mode: {{ type: list_tables }} }}\n"
        ),
    )
    .await;
    let hash = forge_hosted::password::hash_password("correct horse battery").unwrap();
    local.create_user("ada", &hash).await.unwrap();
    let member = local
        .create_user_as("bob", &hash, forge_store::Role::Member)
        .await
        .unwrap();
    local
        .set_project_access(member.id, shop, Some(forge_store::Access::Read))
        .await
        .unwrap();
    let (_, key) = local
        .local()
        .create_api_key(
            crm,
            &ApiKeyInput {
                name: "ci".into(),
                tools: None,
                expires_at: None,
            },
            None,
            None,
        )
        .await
        .unwrap();
    let db_file = dir.path().join(forge_store::DB_FILE);
    let before = std::fs::metadata(&db_file).unwrap().modified().unwrap();

    let db = uniq("mcp_forge_upgrade_");
    let inp = input(&admin, &db);
    let slug = inp.tenant_slug.clone();
    let seen = std::sync::Mutex::new(Vec::new());
    let report = upgrade::run(inp, &local, dir.path(), false, |s| {
        seen.lock().unwrap().push(s);
    })
    .await
    .unwrap();

    let steps: Vec<StepId> = seen.lock().unwrap().iter().map(|s| s.id).collect();
    for id in [
        StepId::Check,
        StepId::Roles,
        StepId::Database,
        StepId::Keys,
        StepId::Tenant,
        StepId::Copy,
        StepId::Switch,
    ] {
        assert!(steps.contains(&id), "{id:?} never reported");
    }
    assert!(report.operator_token.starts_with("mcpop_"));
    assert_eq!(report.disabled_tools, ["crm/broken"]);
    assert_eq!(report.portal_url, format!("http://localhost/t/{slug}/"));
    assert!(dir.path().join("kek.hex").exists());

    let s = hosted_state(dir.path()).await;
    let t = s.store.operator().tenant_by_slug(&slug).await.unwrap();
    let ts = s.store.tenant(t.id);
    let mut slugs: Vec<String> = ts
        .list_projects()
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.slug)
        .collect();
    slugs.sort();
    assert_eq!(slugs, ["crm", "shop"]);
    let tcrm = ts.get_project_by_slug("crm").await.unwrap();
    let tools = ts.list_tools(tcrm.id).await.unwrap();
    assert_eq!(tools.len(), 2);
    for tool in &tools {
        assert_eq!(tool.enabled, tool.name == "ping", "{}", tool.name);
    }
    let tshop = ts.get_project_by_slug("shop").await.unwrap();
    assert_eq!(ts.list_tools(tshop.id).await.unwrap().len(), 1);
    assert_eq!(ts.list_connections(tshop.id).await.unwrap().len(), 1);

    // The set secret is sealed under the tenant and opens to its value.
    let auths = ts.list_auth_configs(tcrm.id).await.unwrap();
    let api = auths.iter().find(|a| a.name == "api").unwrap();
    assert_eq!(api.secret_ref.as_str(), format!("sealed:{set}"));
    let value = s
        .secrets
        .resolve(
            &SecretCtx {
                project_id: tcrm.id,
            },
            &SecretRef::parse(api.secret_ref.as_str()).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(value, "token-value");

    // The admin keeps their password; the member holds keys for one project.
    let (acct, stored) = ts.account_for_login("ada").await.unwrap().unwrap();
    assert!(acct.has_password);
    assert!(forge_hosted::password::verify_password(
        "correct horse battery",
        stored.as_deref()
    ));
    let users = ts.list_users().await.unwrap();
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].login, "bob");
    assert_eq!(users[0].projects, Some(vec![tshop.id]));

    // The old access key works, for the tenant.
    let (kt, _) = s
        .store
        .operator()
        .resolve_api_key(&key)
        .await
        .unwrap()
        .expect("carried key");
    assert_eq!(kt, t.id);

    // SQLite was only read.
    assert_eq!(
        std::fs::metadata(&db_file).unwrap().modified().unwrap(),
        before
    );
    s.shutdown.cancel();
    drop(s);
    drop_database(&admin, &db).await;
}

#[tokio::test]
async fn admin_token_gets_replacement_keys() {
    let Some(admin) = admin_url() else { return };
    let dir = tempfile::tempdir().unwrap();
    let local = Store::open(dir.path()).await.unwrap();
    project(&local, "crm", "version: 1\ntools: []\n").await;
    let db = uniq("mcp_forge_upgrade_");
    let report = upgrade::run(input(&admin, &db), &local, dir.path(), true, |_| {})
        .await
        .unwrap();
    assert_eq!(report.replacement_keys.len(), 1);
    assert_eq!(report.replacement_keys[0].0, "crm");
    assert!(report.replacement_keys[0].1.starts_with("mcpf_"));
    drop_database(&admin, &db).await;
}

#[tokio::test]
async fn check_refuses_non_empty_database() {
    let Some(admin) = admin_url() else { return };
    let dir = tempfile::tempdir().unwrap();
    let local = Store::open(dir.path()).await.unwrap();
    let db = uniq("mcp_forge_upgrade_");
    {
        let mut c = admin_conn(&admin).await;
        sqlx::query(&format!("CREATE DATABASE {db}"))
            .execute(&mut c)
            .await
            .unwrap();
        let url = PgConnectOptions::from_str(&admin).unwrap().database(&db);
        let mut d = url.connect().await.unwrap();
        sqlx::query("CREATE TABLE stuff (id int)")
            .execute(&mut d)
            .await
            .unwrap();
    }
    let err = upgrade::run(input(&admin, &db), &local, dir.path(), false, |_| {})
        .await
        .unwrap_err();
    assert_eq!(err.step, StepId::Check);
    assert!(err.to_string().contains("tables"), "{err}");
    assert!(!dir.path().join(state_file::FILE_NAME).exists());
    assert!(!dir.path().join("kek.hex").exists());
    // The database was not ours to drop.
    upgrade::clean_up(&input(&admin, &db), dir.path(), &err.created)
        .await
        .unwrap();
    assert!(database_exists(&admin, &db).await);
    drop_database(&admin, &db).await;
}

#[tokio::test]
async fn failure_after_database_cleans_up() {
    let Some(admin) = admin_url() else { return };
    let dir = tempfile::tempdir().unwrap();
    let local = Store::open(dir.path()).await.unwrap();
    let db = uniq("mcp_forge_upgrade_");
    let mut inp = input(&admin, &db);
    inp.fail_at = Some(StepId::Tenant);
    let err = upgrade::run(inp.clone(), &local, dir.path(), false, |_| {})
        .await
        .unwrap_err();
    assert_eq!(err.step, StepId::Tenant);
    assert!(err.created.database && err.created.kek && !err.created.roles);
    assert!(!dir.path().join(state_file::FILE_NAME).exists());
    assert!(database_exists(&admin, &db).await);
    upgrade::clean_up(&inp, dir.path(), &err.created)
        .await
        .unwrap();
    assert!(!database_exists(&admin, &db).await);
    assert!(!dir.path().join("kek.hex").exists());
    // Roles that existed before are left alone.
    let mut c = admin_conn(&admin).await;
    let n: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_roles WHERE rolname IN ('forge_app', 'forge_operator')",
    )
    .fetch_one(&mut c)
    .await
    .unwrap();
    assert_eq!(n, 2);
}

#[tokio::test]
async fn empty_secret_counts_as_missing() {
    let Some(admin) = admin_url() else { return };
    let dir = tempfile::tempdir().unwrap();
    let local = Store::open(dir.path()).await.unwrap();
    let empty = uniq("UPG_EMPTY_");
    std::env::set_var(&empty, "");
    project(
        &local,
        "crm",
        &format!(
            "version: 1\nauth_configs:\n  - name: api\n    kind: {{ type: bearer }}\n    secret_ref: env:{empty}\ntools:\n{}",
            http_tool("ping", "api")
        ),
    )
    .await;
    let db = uniq("mcp_forge_upgrade_");
    let report = upgrade::run(input(&admin, &db), &local, dir.path(), false, |_| {})
        .await
        .unwrap();
    assert_eq!(report.disabled_tools, ["crm/ping"]);
    drop_database(&admin, &db).await;
}

#[tokio::test]
async fn error_text_hides_superuser_password() {
    let Some(admin) = admin_url() else { return };
    let dir = tempfile::tempdir().unwrap();
    let local = Store::open(dir.path()).await.unwrap();
    let wrong = PgConnectOptions::from_str(&admin)
        .unwrap()
        .password("Sup3rSecretWrong")
        .to_url_lossy()
        .to_string();
    let err = upgrade::run(
        input(&wrong, &uniq("mcp_forge_upgrade_")),
        &local,
        dir.path(),
        false,
        |_| {},
    )
    .await
    .unwrap_err();
    assert_eq!(err.step, StepId::Check);
    let text = format!("{err} {err:?}");
    assert!(!text.contains("Sup3rSecretWrong"), "{text}");
}

#[test]
fn input_debug_hides_passwords() {
    let mut i = input("postgres://postgres:hunter22@127.0.0.1/postgres", "x");
    i.existing_roles = ExistingRoles::Use {
        app_password: "apppw123".into(),
        operator_password: "oppw456".into(),
    };
    let d = format!("{i:?}");
    for p in ["hunter22", "apppw123", "oppw456"] {
        assert!(!d.contains(p), "{d}");
    }
}
