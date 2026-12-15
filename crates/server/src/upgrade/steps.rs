//! The upgrade's Postgres and file steps, and the check that runs before
//! anything is made.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use forge_core::{Capabilities, EgressMode, EgressRule, InboundPolicy, TenantPolicy};
use forge_store::{Access, Role, Store};
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

use super::copy::{self, Secrets, Source};
use super::{Created, ExistingRoles, UpgradeInput, KEK_FILE};
use crate::hosted::state_file;

const APP_ROLE: &str = "forge_app";
const OPERATOR_ROLE: &str = "forge_operator";
/// Row-level security policies the hosted schema needs.
const MIN_PG_VERSION: i32 = 140_000;

/// How to reach Postgres, and what to do about the roles.
pub(super) struct Pg {
    admin: PgConnectOptions,
    roles: RoleAction,
    database_exists: bool,
}

enum RoleAction {
    Create,
    Reset,
    Use(String, String),
}

impl Pg {
    async fn connect(&self) -> Result<PgConnection, String> {
        self.admin
            .connect()
            .await
            .map_err(|e| format!("connecting as the superuser: {e}"))
    }

    /// `role`'s URL for `database`, on the superuser's host and port.
    pub(super) fn role_url(&self, database: &str, role: &str, password: &str) -> String {
        self.admin
            .clone()
            .database(database)
            .username(role)
            .password(password)
            .to_url_lossy()
            .to_string()
    }

    fn owner_url(&self, database: &str) -> String {
        self.admin
            .clone()
            .database(database)
            .to_url_lossy()
            .to_string()
    }
}

/// A self-hosted account to carry over.
pub(super) struct Account {
    pub username: String,
    pub admin: bool,
    /// Admins only.
    pub password_hash: Option<String>,
    /// Members only: the self-hosted projects they may use.
    pub projects: Vec<Uuid>,
}

/// Everything the check found, for the later steps.
pub(super) struct Plan {
    pub pg: Pg,
    pub projects: Vec<Source>,
    pub secrets: Secrets,
    pub accounts: Vec<Account>,
    pub policy: TenantPolicy,
    pub reconnect_apps: Vec<String>,
    pub admin_token_set: bool,
}

impl Plan {
    pub(super) fn summary(&self) -> String {
        let mut parts = vec![format!(
            "{} project(s), {} account(s), {} secret(s)",
            self.projects.len(),
            self.accounts.len(),
            self.secrets.len()
        )];
        let missing = self.secrets.missing();
        if !missing.is_empty() {
            parts.push(format!(
                "not readable, so their tools will be turned off: {}",
                missing.join(", ")
            ));
        }
        if self.admin_token_set {
            parts.push(
                "MCP_FORGE_ADMIN_TOKEN is set: hosted mode has no admin token, so each project \
                 gets a new access key"
                    .into(),
            );
        }
        if !self.reconnect_apps.is_empty() {
            parts.push(format!(
                "these OAuth apps must connect again: {}",
                self.reconnect_apps.join(", ")
            ));
        }
        parts.join("; ")
    }
}

fn check_input(input: &UpgradeInput, data_dir: &Path) -> Result<(), String> {
    let db = &input.database;
    if db.is_empty()
        || db.len() > 63
        || !db.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        || !db
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(format!(
            "database name `{db}`: use 1 to 63 lower-case letters, digits or `_`, not starting with a digit"
        ));
    }
    if !matches!(input.public_scheme.as_str(), "http" | "https") {
        return Err("the public address must start with http or https".into());
    }
    let host = input.public_host.trim();
    if host.is_empty() || host.contains(['/', ' ']) {
        return Err("the public address needs a host name, like mcp.example.com".into());
    }
    if host.contains(':') {
        return Err(
            "the public address can't have a port: hosted mode must be reachable on port 80 or \
             443, directly or behind a proxy"
                .into(),
        );
    }
    forge_core::validate_new_tenant_slug(&input.tenant_slug)
        .map_err(|e| format!("tenant slug: {}", errors_text(&e)))?;
    if input.tenant_name.trim().is_empty() {
        return Err("the tenant needs a name".into());
    }
    if data_dir.join(KEK_FILE).exists() {
        return Err(format!(
            "{} already exists; move it away first (the upgrade writes a new key there)",
            data_dir.join(KEK_FILE).display()
        ));
    }
    if data_dir.join(state_file::FILE_NAME).exists() {
        return Err("this install was already upgraded".into());
    }
    let probe = data_dir.join(".upgrade-probe");
    std::fs::write(&probe, b"")
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|e| {
            format!(
                "the data directory {} isn't writable: {e}",
                data_dir.display()
            )
        })?;
    Ok(())
}

fn errors_text(e: &forge_core::ValidationErrors) -> String {
    e.errors
        .iter()
        .map(|f| f.message.clone())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Step 1: refuses anything that would fail later, and reads what will be
/// copied. Makes nothing.
pub(super) async fn check(
    input: &UpgradeInput,
    local: &Store,
    data_dir: &Path,
    admin_token_set: bool,
) -> Result<Plan, String> {
    check_input(input, data_dir)?;
    let admin = PgConnectOptions::from_str(&input.superuser_url).map_err(|_| {
        "the superuser URL isn't a Postgres URL (postgres://user:password@host/db)".to_owned()
    })?;
    let mut c = admin
        .connect()
        .await
        .map_err(|e| format!("connecting as the superuser: {e}"))?;
    let (superuser, version): (bool, i32) = sqlx::query_as(
        "SELECT rolsuper, current_setting('server_version_num')::int FROM pg_roles \
         WHERE rolname = current_user",
    )
    .fetch_one(&mut c)
    .await
    .map_err(|e| format!("reading the server's settings: {e}"))?;
    if !superuser {
        return Err(
            "the URL's user isn't a superuser; the upgrade creates roles and a database".into(),
        );
    }
    if version < MIN_PG_VERSION {
        return Err(format!(
            "Postgres {} is too old; hosted mode needs 14 or later",
            version / 10_000
        ));
    }
    let existing: Vec<String> =
        sqlx::query_scalar("SELECT rolname::text FROM pg_roles WHERE rolname IN ($1, $2)")
            .bind(APP_ROLE)
            .bind(OPERATOR_ROLE)
            .fetch_all(&mut c)
            .await
            .map_err(|e| format!("reading roles: {e}"))?;
    let roles = match (existing.len(), &input.existing_roles) {
        (0, _) => RoleAction::Create,
        (2, ExistingRoles::Create) => {
            return Err(format!(
                "the roles {APP_ROLE} and {OPERATOR_ROLE} already exist on this server; choose \
                 to reset their passwords or enter them"
            ))
        }
        (2, ExistingRoles::Reset) => RoleAction::Reset,
        (
            2,
            ExistingRoles::Use {
                app_password,
                operator_password,
            },
        ) => RoleAction::Use(app_password.clone(), operator_password.clone()),
        _ => {
            return Err(format!(
                "only one of {APP_ROLE} and {OPERATOR_ROLE} exists on this server; create or \
                 drop the other first"
            ))
        }
    };
    let database_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
            .bind(&input.database)
            .fetch_one(&mut c)
            .await
            .map_err(|e| format!("reading databases: {e}"))?;
    let _ = c.close().await;
    if database_exists {
        let mut d = admin
            .clone()
            .database(&input.database)
            .connect()
            .await
            .map_err(|e| format!("connecting to database `{}`: {e}", input.database))?;
        let tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_tables WHERE schemaname NOT IN ('pg_catalog', 'information_schema')",
        )
        .fetch_one(&mut d)
        .await
        .map_err(|e| format!("reading database `{}`: {e}", input.database))?;
        let _ = d.close().await;
        if tables > 0 {
            return Err(format!(
                "database `{}` already has tables; choose another name or empty it",
                input.database
            ));
        }
    }

    let lt = local.local();
    let mut projects = Vec::new();
    let mut reconnect = BTreeSet::new();
    for p in lt.list_projects().await.map_err(|e| e.to_string())? {
        let bundle = copy::export(&lt, p.id).await?;
        for g in lt
            .list_oauth_grants(p.id)
            .await
            .map_err(|e| e.to_string())?
        {
            reconnect.insert(g.client_name);
        }
        projects.push(Source { project: p, bundle });
    }
    let secrets = Secrets::read(&projects).await;
    let mut accounts = Vec::new();
    for u in local.list_users().await.map_err(|e| e.to_string())? {
        let admin = u.role == Role::Admin;
        accounts.push(Account {
            password_hash: if admin {
                Some(local.password_hash(u.id).await.map_err(|e| e.to_string())?)
            } else {
                None
            },
            projects: if admin {
                Vec::new()
            } else {
                local
                    .user_access(u.id)
                    .await
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .filter(|(_, a)| matches!(a, Access::Read | Access::Write))
                    .map(|(p, _)| p)
                    .collect()
            },
            username: u.username,
            admin,
        });
    }
    Ok(Plan {
        policy: policy_for(&projects),
        pg: Pg {
            admin,
            roles,
            database_exists,
        },
        projects,
        secrets,
        accounts,
        reconnect_apps: reconnect.into_iter().collect(),
        admin_token_set,
    })
}

/// Public egress, access keys and every capability the projects use.
fn policy_for(projects: &[Source]) -> TenantPolicy {
    let mut caps = Capabilities {
        http_tools: true,
        ..Capabilities::default()
    };
    for s in projects {
        let conns = s.bundle["db_connections"].as_array();
        if conns.is_some_and(|c| !c.is_empty()) {
            caps.db_connections = true;
        }
        if conns.is_some_and(|c| {
            c.iter()
                .any(|c| c["access_mode"].as_str() == Some("curated_write"))
        }) {
            caps.curated_write = true;
        }
        if s.bundle["tools"].as_array().is_some_and(|t| {
            t.iter()
                .any(|t| t["kind"]["type"] == "sql" && t["kind"]["mode"]["type"] == "run_sql")
        }) {
            caps.run_sql = true;
        }
    }
    TenantPolicy {
        egress: EgressRule {
            mode: EgressMode::Public,
            hosts: Vec::new(),
        },
        capabilities: caps,
        inbound: InboundPolicy {
            oauth: true,
            external_jwt: false,
            api_key: true,
            key_max_days: None,
        },
        ..TenantPolicy::default()
    }
}

/// 32 random hex characters.
fn password() -> String {
    hex::encode(&forge_hosted::random_key()[..16])
}

/// Step 2: `(app password, operator password)`, as
/// `deploy/postgres-roles.sql` makes them.
pub(super) async fn roles(pg: &Pg, created: &mut Created) -> Result<(String, String), String> {
    match &pg.roles {
        RoleAction::Use(a, o) => Ok((a.clone(), o.clone())),
        RoleAction::Create | RoleAction::Reset => {
            let (app, op) = (password(), password());
            let mut c = pg.connect().await?;
            let create = matches!(pg.roles, RoleAction::Create);
            for (role, pw, bypass) in [
                (APP_ROLE, &app, "NOBYPASSRLS"),
                (OPERATOR_ROLE, &op, "BYPASSRLS"),
            ] {
                // Hex passwords and fixed role names: nothing to escape.
                let sql = if create {
                    format!("CREATE ROLE {role} LOGIN {bypass} NOSUPERUSER PASSWORD '{pw}'")
                } else {
                    format!("ALTER ROLE {role} WITH LOGIN PASSWORD '{pw}'")
                };
                sqlx::query(&sql).execute(&mut c).await.map_err(|e| {
                    format!(
                        "{} role {role}: {e}",
                        if create { "creating" } else { "resetting" }
                    )
                })?;
                if create {
                    created.roles = true;
                }
            }
            let _ = c.close().await;
            Ok((app, op))
        }
    }
}

/// Step 3: creates the database (unless it exists, empty) and runs the
/// hosted migrations as its owner.
pub(super) async fn database(
    input: &UpgradeInput,
    pg: &Pg,
    created: &mut Created,
) -> Result<(), String> {
    if !pg.database_exists {
        let mut c = pg.connect().await?;
        // The name was checked to be [a-z0-9_].
        sqlx::query(&format!("CREATE DATABASE {}", input.database))
            .execute(&mut c)
            .await
            .map_err(|e| format!("creating database `{}`: {e}", input.database))?;
        created.database = true;
        let _ = c.close().await;
    }
    Store::migrate_pg(&pg.owner_url(&input.database))
        .await
        .map_err(|e| format!("setting up the schema: {e}"))
}

/// Step 4: a new key-encryption key, readable by its owner only.
pub(super) fn write_kek(data_dir: &Path) -> Result<PathBuf, String> {
    let path = data_dir.join(KEK_FILE);
    let key = hex::encode(&forge_hosted::random_key()[..]);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, key.as_bytes()))
        .map_err(|e| format!("writing {}: {e}", path.display()))?;
    state_file::owner_only(&path).map_err(|e| format!("{e:#}"))?;
    Ok(path)
}

/// Drops the database and roles a run created.
pub(super) async fn clean_up(input: &UpgradeInput, created: &Created) -> Result<(), String> {
    if !created.database && !created.roles {
        return Ok(());
    }
    let admin = PgConnectOptions::from_str(&input.superuser_url)
        .map_err(|_| "the superuser URL isn't a Postgres URL".to_owned())?;
    let mut c = admin
        .connect()
        .await
        .map_err(|e| format!("connecting as the superuser: {e}"))?;
    if created.database {
        sqlx::query(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            input.database
        ))
        .execute(&mut c)
        .await
        .map_err(|e| format!("dropping database `{}`: {e}", input.database))?;
    }
    if created.roles {
        for role in [OPERATOR_ROLE, APP_ROLE] {
            sqlx::query(&format!("DROP ROLE IF EXISTS {role}"))
                .execute(&mut c)
                .await
                .map_err(|e| format!("dropping role {role}: {e}"))?;
        }
    }
    let _ = c.close().await;
    Ok(())
}
