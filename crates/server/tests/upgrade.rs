//! Upgrading a self-hosted install into a hosted tenant, against a real
//! Postgres (skipped without `MCP_FORGE_PG_ADMIN_URL`). Each test uses its
//! own database; the shared `forge_app` / `forge_operator` roles keep their
//! test password (`forge_test`), so the tests use them as they are.

mod hosted_common;
mod serve_common;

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
    let report = upgrade::run(inp, &local, dir.path(), false, None, |s| {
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
    assert!(serde_json::to_value(&report)
        .unwrap()
        .get("operator_token")
        .is_none());
    assert_eq!(report.disabled_tools, ["crm/broken"]);
    assert_eq!(report.portal_url, format!("http://localhost/t/{slug}/"));
    assert_eq!(report.console_url, "http://localhost/");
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
    let report = upgrade::run(input(&admin, &db), &local, dir.path(), true, None, |_| {})
        .await
        .unwrap();
    assert_eq!(report.replacement_keys.len(), 1);
    assert_eq!(report.replacement_keys[0].0, "crm");
    assert!(report.replacement_keys[0].1.starts_with("mcpf_"));
    drop_database(&admin, &db).await;
}

#[tokio::test]
async fn demoted_initiator_prevents_switch() {
    let Some(admin) = admin_url() else { return };
    let dir = tempfile::tempdir().unwrap();
    let local = Store::open(dir.path()).await.unwrap();
    let hash = mcp_forge::login::hash_password("correct horse battery");
    local.create_user("ada", &hash).await.unwrap();
    let initiator = local.create_user("zoe", &hash).await.unwrap().id;
    local
        .set_user_role(initiator, forge_store::Role::Member)
        .await
        .unwrap();
    let db = uniq("mcp_forge_upgrade_");
    let inp = input(&admin, &db);
    let err = upgrade::run(
        inp.clone(),
        &local,
        dir.path(),
        false,
        Some(initiator),
        |_| {},
    )
    .await
    .unwrap_err();
    assert_eq!(err.step, StepId::Copy);
    assert!(!dir.path().join(state_file::FILE_NAME).exists());
    upgrade::clean_up(&inp, dir.path(), &err.created)
        .await
        .unwrap();
    assert!(!database_exists(&admin, &db).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operator_change_after_copy_prevents_switch() {
    let Some(admin) = admin_url() else { return };
    let hash = mcp_forge::login::hash_password("correct horse battery");
    for demote in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let local = Store::open(dir.path()).await.unwrap();
        local.create_user("ada", &hash).await.unwrap();
        let id = local.create_user("zoe", &hash).await.unwrap().id;
        let db = uniq("mcp_forge_upgrade_");
        let inp = input(&admin, &db);
        let result = upgrade::run(inp.clone(), &local, dir.path(), false, Some(id), |step| {
            // Interleave a committed change after the Postgres insert, before hosted.json.
            if step.id == StepId::Switch && step.status == upgrade::StepStatus::Running {
                tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(async {
                        if demote {
                            local
                                .set_user_role(id, forge_store::Role::Member)
                                .await
                                .unwrap();
                        } else {
                            let reset =
                                mcp_forge::login::hash_password("new administrator password");
                            local.set_password(id, &reset, None).await.unwrap();
                        }
                    })
                });
            }
        })
        .await;
        let err = result.unwrap_err();
        assert_eq!(err.step, StepId::Switch);
        assert!(!dir.path().join(state_file::FILE_NAME).exists());
        let mut target = PgConnectOptions::from_str(&admin)
            .unwrap()
            .database(&db)
            .connect()
            .await
            .unwrap();
        let active: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM operator_accounts WHERE NOT disabled)")
                .fetch_one(&mut target)
                .await
                .unwrap();
        drop(target);
        upgrade::clean_up(&inp, dir.path(), &err.created)
            .await
            .unwrap();
        assert!(!active, "failed upgrade left an active operator");
    }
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
    let err = upgrade::run(input(&admin, &db), &local, dir.path(), false, None, |_| {})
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
    let err = upgrade::run(inp.clone(), &local, dir.path(), false, None, |_| {})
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
    let report = upgrade::run(input(&admin, &db), &local, dir.path(), false, None, |_| {})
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
        None,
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

// ---- The API: /api/upgrade ----

mod api {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use forge_exec_http::MapSecretResolver;
    use forge_store::Store;
    use mcp_forge::login::{hash_password, CSRF_HEADER, SESSION_COOKIE};
    use mcp_forge::upgrade::api::Restarter;
    use mcp_forge::upgrade::StepId;
    use mcp_forge::{AppState, Security};
    use reqwest::header::{COOKIE, SET_COOKIE};
    use reqwest::{Client, StatusCode};
    use serde_json::{json, Value};
    use tokio::net::TcpListener;

    const PASSWORD: &str = "correct horse battery";
    const BEARER: &str = "self-hosted-api-token";

    #[derive(Default)]
    struct Fake(AtomicUsize);
    impl Restarter for Fake {
        fn restart(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct Server {
        base: String,
        state: AppState,
        http: Client,
        restarts: Arc<Fake>,
        _dir: tempfile::TempDir,
    }

    impl Server {
        async fn start() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path()).await.unwrap();
            store
                .create_user("ada", &hash_password(PASSWORD))
                .await
                .unwrap();
            store
                .create_user_as("bob", &hash_password(PASSWORD), forge_store::Role::Member)
                .await
                .unwrap();
            let restarts = Arc::new(Fake::default());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let state = AppState::new(store, Arc::new(MapSecretResolver::default()))
                .with_security(Security {
                    admin_token: Some(BEARER.into()),
                    ..Security::default()
                })
                .with_data_dir(dir.path().to_path_buf())
                .with_restarter(restarts.clone());
            tokio::spawn(mcp_forge::serve(
                listener,
                state.clone(),
                std::future::pending(),
            ));
            Self {
                base,
                state,
                http: Client::new(),
                restarts,
                _dir: dir,
            }
        }

        async fn session(&self, user: &str) -> String {
            let r = self
                .http
                .post(format!("{}/api/auth/login", self.base))
                .header(CSRF_HEADER, "1")
                .json(&json!({ "username": user, "password": PASSWORD }))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            let c = r.headers()[SET_COOKIE].to_str().unwrap().to_owned();
            c.strip_prefix(&format!("{SESSION_COOKIE}="))
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned()
        }

        async fn call(
            &self,
            method: reqwest::Method,
            session: &str,
            body: Option<Value>,
        ) -> (StatusCode, Value) {
            let mut req = self
                .http
                .request(method, format!("{}/api/upgrade", self.base))
                .header(CSRF_HEADER, "1")
                .header(COOKIE, format!("{SESSION_COOKIE}={session}"));
            if let Some(b) = body {
                req = req.json(&b);
            }
            let r = req.send().await.unwrap();
            let st = r.status();
            (st, r.json().await.unwrap_or(Value::Null))
        }

        async fn reject_invalid_bearer(&self, method: reqwest::Method, session: &str) {
            let response = self
                .http
                .request(method, format!("{}/api/upgrade", self.base))
                .bearer_auth("wrong-token")
                .header(CSRF_HEADER, "1")
                .header(COOKIE, format!("{SESSION_COOKIE}={session}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }

        /// Polls until the run leaves `running`.
        async fn settle(&self, session: &str) -> Value {
            for _ in 0..300 {
                let (_, v) = self.call(reqwest::Method::GET, session, None).await;
                if v["state"] != "running" {
                    return v;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("upgrade never finished");
        }
    }

    fn body(admin: &str, db: &str) -> Value {
        json!({
            "superuser_url": admin,
            "database": db,
            "public_scheme": "http",
            "public_host": "localhost",
            "tenant_slug": super::uniq("up"),
            "tenant_name": "Upgraded",
            "existing_roles": { "mode": "use", "app_password": "forge_test", "operator_password": "forge_test" },
        })
    }

    /// The real program, watched by its parent: it comes back hosted.
    #[tokio::test]
    async fn upgrade_restart_still_works() {
        let Some(admin) = super::admin_url() else {
            return;
        };
        let db = super::uniq("mcp_forge_upgrade_");
        let dir = tempfile::tempdir().unwrap();
        Store::open(dir.path())
            .await
            .unwrap()
            .create_user("ada", &hash_password(PASSWORD))
            .await
            .unwrap();
        let port = super::serve_common::free_port();
        let mut w = super::serve_common::Watched::start_in(dir, port, &[]).await;
        w.listens().await;
        let base = format!("http://127.0.0.1:{port}");
        let http = Client::new();
        let r = http
            .post(format!("{base}/api/auth/login"))
            .header(CSRF_HEADER, "1")
            .json(&json!({ "username": "ada", "password": PASSWORD }))
            .send()
            .await
            .unwrap();
        let cookie = r.headers()[SET_COOKIE].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap();
        let upgrade = |method| {
            http.request(method, format!("{base}/api/upgrade"))
                .header(CSRF_HEADER, "1")
                .header(COOKIE, cookie)
        };
        let r = upgrade(reqwest::Method::POST).json(&body(&admin, &db));
        assert_eq!(r.send().await.unwrap().status(), StatusCode::ACCEPTED);
        loop {
            let r = upgrade(reqwest::Method::GET).send().await.unwrap();
            let v: Value = r.json().await.unwrap();
            if v["state"] != "running" {
                assert_eq!(v["state"], "succeeded", "{v}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        w.server(2).await;
        w.listens().await;
        let log = w.log();
        assert!(log.contains("mcp-forge (hosted) listening"), "{log}");
        assert!(!log.contains("crashed"), "{log}");
        assert!(w.parent.try_wait().unwrap().is_none());
        drop(w);
        super::drop_database(&admin, &db).await;
    }

    #[tokio::test]
    async fn member_is_refused() {
        let s = Server::start().await;
        let bob = s.session("bob").await;
        let (st, _) = s.call(reqwest::Method::GET, &bob, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        let (st, _) = s
            .call(
                reqwest::Method::POST,
                &bob,
                Some(body("postgres://x@y/z", "x")),
            )
            .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn bad_fields_are_reported() {
        let s = Server::start().await;
        let ada = s.session("ada").await;
        let mut b = body("postgres://x@y/z", "mcp_forge");
        b["public_host"] = json!("localhost:7410");
        b["tenant_slug"] = json!("Bad Slug");
        b["tenant_name"] = json!(" ");
        let (st, v) = s.call(reqwest::Method::POST, &ada, Some(b)).await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
        let fields: Vec<&str> = v["error"]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["field"].as_str().unwrap())
            .collect();
        for f in ["public_host", "tenant_slug", "tenant_name"] {
            assert!(fields.contains(&f), "{f} missing from {v}");
        }
        let (_, v) = s.call(reqwest::Method::GET, &ada, None).await;
        assert_eq!(v["state"], "idle");
        assert!(v["hostname"].is_string(), "{v}");
    }

    #[tokio::test]
    async fn invalid_bearer_cannot_start_an_upgrade_with_an_admin_cookie() {
        let s = Server::start().await;
        let session = s.session("ada").await;
        let response = s
            .http
            .post(format!("{}/api/upgrade", s.base))
            .bearer_auth("wrong-token")
            .header(CSRF_HEADER, "1")
            .header(COOKIE, format!("{SESSION_COOKIE}={session}"))
            .json(&body("postgres://127.0.0.1:1/db", "x"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let (_, status) = s.call(reqwest::Method::GET, &session, None).await;
        assert_eq!(status["state"], "idle");
    }

    #[tokio::test]
    async fn upgrade_operator_identity() {
        let Some(admin) = super::admin_url() else {
            return;
        };
        let s = Server::start().await;
        let original_hash = hash_password(PASSWORD);
        s.state
            .store
            .create_user("Zoe", &original_hash)
            .await
            .unwrap();
        let zoe = s.session("Zoe").await;
        let db = super::uniq("mcp_forge_upgrade_");
        let input = body(&admin, &db);
        let portal = format!(
            "http://localhost/t/{}/",
            input["tenant_slug"].as_str().unwrap()
        );
        let (st, v) = s.call(reqwest::Method::POST, &zoe, Some(input)).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{v}");
        assert_eq!(v["steps"].as_array().unwrap().len(), 8);
        // A second start is refused, running or done.
        let (st, _) = s
            .call(reqwest::Method::POST, &zoe, Some(body(&admin, &db)))
            .await;
        assert_eq!(st, StatusCode::CONFLICT);
        // Don't consume the one-time report while waiting for the switch.
        tokio::time::timeout(Duration::from_secs(20), async {
            while !s._dir.path().join(super::state_file::FILE_NAME).exists() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        s.reject_invalid_bearer(reqwest::Method::GET, &zoe).await;
        let done = s.settle(&zoe).await;
        assert_eq!(done["state"], "succeeded");
        let report = &done["report"];
        assert_eq!(report["portal_url"], portal);
        assert_eq!(report["console_url"], "http://localhost/");
        assert!(report.get("operator_setup").is_none());
        // The report, with its secrets, is shown once.
        let (_, again) = s.call(reqwest::Method::GET, &zoe, None).await;
        assert_eq!(again["state"], "succeeded");
        assert_eq!(again["report"], Value::Null);
        assert_eq!(s.restarts.0.load(Ordering::SeqCst), 0);
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert_eq!(s.restarts.0.load(Ordering::SeqCst), 1);

        let file = super::state_file::load(s._dir.path()).unwrap().unwrap();
        let hosted = super::hosted_common::Hosted::start_args(
            env!("CARGO_CRATE_NAME"),
            false,
            None,
            |args| {
                *args = super::HostedArgs::default();
                super::state_file::apply(args, &file);
            },
        )
        .await
        .unwrap();
        let login = |user: &str| {
            s.http
                .post(format!("http://{}/operator/auth/login", hosted.addr))
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header(CSRF_HEADER, "1")
                .json(&json!({"username": user, "password": PASSWORD}))
                .send()
        };
        let initiator_login = login("Zoe").await.unwrap();
        let other_admin_login = login("ada").await.unwrap();
        let member_login = login("bob").await.unwrap();
        let stored = hosted
            .state
            .store
            .operator()
            .operator_credentials("Zoe")
            .await
            .unwrap();
        hosted.state.shutdown.cancel();
        super::drop_database(&admin, &db).await;
        assert_eq!(initiator_login.status(), 200);
        assert_eq!(other_admin_login.status(), 401);
        assert_eq!(member_login.status(), 401);
        assert!(stored.is_some_and(|(_, hash)| hash == original_hash));
        let operator = initiator_login.json::<Value>().await.unwrap();
        assert_eq!(operator["name"], "Zoe");
        assert_eq!(operator["scopes"], json!(forge_store::OPERATOR_SCOPES));
        assert!(report.get("operator_token").is_none());
    }

    #[tokio::test]
    async fn bearer_upgrade_never_promotes_a_tenant_account() {
        let Some(admin) = super::admin_url() else {
            return;
        };
        let s = Server::start().await;
        let db = super::uniq("mcp_forge_upgrade_");
        let mut input = body(&admin, &db);
        let (ada, _) = s
            .state
            .store
            .find_user_credentials("ada")
            .await
            .unwrap()
            .unwrap();
        input["initiator"] = json!(ada.id);
        let response = s
            .http
            .post(format!("{}/api/upgrade", s.base))
            .bearer_auth(BEARER)
            .json(&input)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let done = s.settle(&s.session("ada").await).await;
        assert_eq!(done["state"], "succeeded");
        let state = super::hosted_state(s._dir.path()).await;
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM operator_accounts), (SELECT count(*) FROM operator_tokens)"
        ).fetch_one(forge_store::pg_test::operator_pool(&state.store)).await.unwrap();
        state.shutdown.cancel();
        super::drop_database(&admin, &db).await;
        assert_eq!(counts, (0, 0));
        let report = &done["report"];
        assert!(report.get("operator_token").is_none());
        assert!(report["operator_setup"]
            .as_str()
            .unwrap()
            .contains("operator add"));
    }

    #[tokio::test]
    async fn unusable_operator_password_prevents_switch() {
        let Some(admin) = super::admin_url() else {
            return;
        };
        let s = Server::start().await;
        let session = s.session("ada").await;
        let (ada, _) = s
            .state
            .store
            .find_user_credentials("ada")
            .await
            .unwrap()
            .unwrap();
        let keep = mcp_forge::login::token_hash(&session);
        s.state
            .store
            .set_password(ada.id, "bad-password-record", Some(&keep))
            .await
            .unwrap();
        let db = super::uniq("mcp_forge_upgrade_");
        let (st, _) = s
            .call(reqwest::Method::POST, &session, Some(body(&admin, &db)))
            .await;
        assert_eq!(st, StatusCode::ACCEPTED);
        let done = s.settle(&session).await;
        super::drop_database(&admin, &db).await;
        assert_eq!(done["state"], "failed");
        assert!(!done.to_string().contains("bad-password-record"));
        assert!(!s._dir.path().join(super::state_file::FILE_NAME).exists());
    }

    #[tokio::test]
    async fn clean_up_after_failure() {
        let Some(admin) = super::admin_url() else {
            return;
        };
        let s = Server::start().await;
        let ada = s.session("ada").await;
        s.state.upgrade.fail_at(Some(StepId::Copy));
        let db = super::uniq("mcp_forge_upgrade_");
        let (st, _) = s.call(reqwest::Method::DELETE, &ada, None).await;
        assert_eq!(st, StatusCode::CONFLICT, "nothing to clean up yet");
        let (st, _) = s
            .call(reqwest::Method::POST, &ada, Some(body(&admin, &db)))
            .await;
        assert_eq!(st, StatusCode::ACCEPTED);
        let done = s.settle(&ada).await;
        assert_eq!(done["state"], "failed", "{done}");
        let failed: Vec<&Value> = done["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["status"] == "failed")
            .collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0]["id"], "copy");
        assert!(super::database_exists(&admin, &db).await);
        s.reject_invalid_bearer(reqwest::Method::DELETE, &ada).await;
        assert!(super::database_exists(&admin, &db).await);
        let (st, v) = s.call(reqwest::Method::DELETE, &ada, None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert!(!super::database_exists(&admin, &db).await);
        let (_, v) = s.call(reqwest::Method::GET, &ada, None).await;
        assert_eq!(v["state"], "idle");
        assert_eq!(s.restarts.0.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn crash_after_database_cleans_up() {
    let Some(admin) = admin_url() else { return };
    let dir = tempfile::tempdir().unwrap();
    let local = Store::open(dir.path()).await.unwrap();
    let db = uniq("mcp_forge_upgrade_");
    let inp = input(&admin, &db);
    let made = std::sync::Mutex::default();
    let run = upgrade::run_noting(
        inp.clone(),
        &local,
        dir.path(),
        false,
        None,
        &made,
        |step| assert!(step.id != StepId::Tenant || step.status != upgrade::StepStatus::Running),
    );
    assert!(forge_mcp::fault::catch(run).await.is_err());
    let made = *made.lock().unwrap();
    assert!(made.database && made.kek && !made.roles);
    upgrade::clean_up(&inp, dir.path(), &made).await.unwrap();
    assert!(!database_exists(&admin, &db).await);
    assert!(!dir.path().join("kek.hex").exists());
}
