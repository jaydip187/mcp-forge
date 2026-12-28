//! Upgrading a self-hosted install into a hosted tenant: Postgres roles and
//! a database, a key file, a tenant holding every project, then
//! `hosted.json`, which makes the next start hosted. Until that file is
//! written nothing self-hosted has changed (SQLite is only read), so a
//! failed run leaves the install as it was; [`clean_up`] removes what the
//! run made.

pub mod api;
mod copy;
mod steps;

use std::fmt;
use std::path::Path;
use std::sync::Mutex;

use forge_store::Store;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::hosted::state_file::{self, HostedFile};
use crate::hosted::{startup, HostedArgs};

/// The key-encryption key file the upgrade writes in the data directory.
pub const KEK_FILE: &str = "kek.hex";
/// What hosted mode serves after an upgrade: the operator console and the
/// tenant portal.
const UI: &str = "console+portal";

/// What the admin entered in the upgrade form.
#[derive(Clone, Deserialize)]
pub struct UpgradeInput {
    /// A Postgres superuser's URL; used for the setup only, never stored.
    pub superuser_url: String,
    #[serde(default = "default_database")]
    pub database: String,
    /// `http` or `https`, as clients will reach the server.
    pub public_scheme: String,
    /// The host clients will reach the server on, without a port.
    pub public_host: String,
    pub tenant_slug: String,
    pub tenant_name: String,
    #[serde(default)]
    pub existing_roles: ExistingRoles,
    /// Tests only: the run fails on reaching this step.
    #[doc(hidden)]
    #[serde(skip)]
    pub fail_at: Option<StepId>,
}

fn default_database() -> String {
    "mcp_forge".into()
}

impl fmt::Debug for UpgradeInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpgradeInput")
            .field("superuser_url", &redact_url(&self.superuser_url))
            .field("database", &self.database)
            .field("public_scheme", &self.public_scheme)
            .field("public_host", &self.public_host)
            .field("tenant_slug", &self.tenant_slug)
            .field("tenant_name", &self.tenant_name)
            .field("existing_roles", &self.existing_roles)
            .finish_non_exhaustive()
    }
}

impl UpgradeInput {
    /// Every password the input holds, to keep out of messages.
    fn passwords(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(u) = url::Url::parse(&self.superuser_url) {
            if let Some(p) = u.password() {
                out.push(p.to_owned());
                if let Ok(d) = urlencoding_decode(p) {
                    out.push(d);
                }
            }
        }
        if let ExistingRoles::Use {
            app_password,
            operator_password,
        } = &self.existing_roles
        {
            out.push(app_password.clone());
            out.push(operator_password.clone());
        }
        out.retain(|p| !p.is_empty());
        out
    }
}

fn urlencoding_decode(s: &str) -> Result<String, std::string::FromUtf8Error> {
    let bytes: Vec<u8> = url::form_urlencoded::parse(format!("x={s}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned().into_bytes())
        .unwrap_or_default();
    String::from_utf8(bytes)
}

/// The URL with its password replaced.
fn redact_url(u: &str) -> String {
    match url::Url::parse(u) {
        Ok(mut url) if url.password().is_some() => {
            let _ = url.set_password(Some("***"));
            url.to_string()
        }
        Ok(url) => url.to_string(),
        Err(_) => "(not a URL)".into(),
    }
}

/// The form's field errors (also refused by the check step).
pub fn input_errors(input: &UpgradeInput) -> forge_core::ValidationErrors {
    let mut e = forge_core::ValidationErrors::default();
    if input.superuser_url.trim().is_empty() {
        e.push("superuser_url", "enter a Postgres superuser URL");
    }
    let db = &input.database;
    if db.is_empty()
        || db.len() > 63
        || !db.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        || !db
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        e.push(
            "database",
            "use 1 to 63 lower-case letters, digits or `_`, not starting with a digit",
        );
    }
    if !matches!(input.public_scheme.as_str(), "http" | "https") {
        e.push("public_scheme", "use http or https");
    }
    let host = input.public_host.trim();
    if host.is_empty() || host.contains(['/', ' ']) {
        e.push("public_host", "enter a host name, like mcp.example.com");
    } else if host.contains(':') {
        e.push(
            "public_host",
            "no port: hosted mode must be reachable on port 80 or 443, directly or behind a proxy",
        );
    }
    if let Err(errs) = forge_core::validate_new_tenant_slug(&input.tenant_slug) {
        for f in errs.errors {
            e.push("tenant_slug", f.message);
        }
    }
    if input.tenant_name.trim().is_empty() {
        e.push("tenant_name", "enter a name");
    }
    if let ExistingRoles::Use {
        app_password,
        operator_password,
    } = &input.existing_roles
    {
        if app_password.is_empty() || operator_password.is_empty() {
            e.push("existing_roles", "enter both roles' passwords");
        }
    }
    e
}

/// What to do when `forge_app` and `forge_operator` already exist (they are
/// shared by every database on the server).
#[derive(Clone, Default, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ExistingRoles {
    /// Create them; the check fails if they exist.
    #[default]
    Create,
    /// Give them new random passwords.
    Reset,
    /// Keep them, with these passwords.
    Use {
        app_password: String,
        operator_password: String,
    },
}

impl fmt::Debug for ExistingRoles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ExistingRoles::Create => "Create",
            ExistingRoles::Reset => "Reset",
            ExistingRoles::Use { .. } => "Use { .. }",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepId {
    Check,
    Roles,
    Database,
    Keys,
    Tenant,
    Copy,
    Switch,
    Restart,
}

impl StepId {
    pub const ALL: [StepId; 8] = [
        StepId::Check,
        StepId::Roles,
        StepId::Database,
        StepId::Keys,
        StepId::Tenant,
        StepId::Copy,
        StepId::Switch,
        StepId::Restart,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            StepId::Check => "check",
            StepId::Roles => "roles",
            StepId::Database => "database",
            StepId::Keys => "keys",
            StepId::Tenant => "tenant",
            StepId::Copy => "copy",
            StepId::Switch => "switch",
            StepId::Restart => "restart",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepState {
    pub id: StepId,
    pub status: StepStatus,
    pub message: Option<String>,
}

/// What the admin needs once, after a successful run.
#[derive(Clone, Default, Serialize)]
pub struct UpgradeReport {
    /// Local provisioning instructions when the caller had no login session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operator_setup: Option<String>,
    /// `(project slug, mcpf_ key)` replacing the self-hosted admin token.
    pub replacement_keys: Vec<(String, String)>,
    /// `project/tool` turned off: a secret was missing, or the tool needs a
    /// file database hosted mode can't reach.
    pub disabled_tools: Vec<String>,
    /// OAuth-connected MCP clients, which must connect again.
    pub reconnect_apps: Vec<String>,
    pub portal_url: String,
    pub console_url: String,
}

impl fmt::Debug for UpgradeReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpgradeReport")
            .field("replacement_keys", &self.replacement_keys.len())
            .field("disabled_tools", &self.disabled_tools)
            .field("reconnect_apps", &self.reconnect_apps)
            .field("portal_url", &self.portal_url)
            .field("console_url", &self.console_url)
            .finish_non_exhaustive()
    }
}

/// What a run made, so [`clean_up`] removes that and nothing else.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    pub roles: bool,
    pub database: bool,
    pub kek: bool,
}

/// A failed run: the step, what it had made, and why (passwords removed).
#[derive(Clone)]
pub struct UpgradeError {
    pub step: StepId,
    pub created: Created,
    message: String,
}

impl UpgradeError {
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for UpgradeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.step.as_str(), self.message)
    }
}

impl fmt::Debug for UpgradeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for UpgradeError {}

/// Reports steps as they go, and fails on purpose at `fail_at`.
struct Tracker<'a, F: Fn(StepState)> {
    progress: &'a F,
    step: StepId,
    created: &'a Mutex<Created>,
    fail_at: Option<StepId>,
}

impl<F: Fn(StepState)> Tracker<'_, F> {
    fn start(&mut self, id: StepId) -> Result<(), String> {
        self.step = id;
        (self.progress)(StepState {
            id,
            status: StepStatus::Running,
            message: None,
        });
        if self.fail_at == Some(id) {
            return Err("stopped here on purpose (test)".into());
        }
        Ok(())
    }

    fn done(&self, message: Option<String>) {
        (self.progress)(StepState {
            id: self.step,
            status: StepStatus::Done,
            message,
        });
    }
}

/// Runs Check through Switch. On success the next start is hosted; the
/// caller restarts the server. Only a verified session supplies an initiator.
pub async fn run(
    input: UpgradeInput,
    local: &Store,
    data_dir: &Path,
    admin_token_set: bool,
    initiator: Option<Uuid>,
    progress: impl Fn(StepState),
) -> Result<UpgradeReport, UpgradeError> {
    let made = Mutex::default();
    run_noting(
        input,
        local,
        data_dir,
        admin_token_set,
        initiator,
        &made,
        progress,
    )
    .await
}

/// [`run`], noting in `made` what it makes as it goes, so that is known
/// even if it crashes.
pub async fn run_noting(
    input: UpgradeInput,
    local: &Store,
    data_dir: &Path,
    admin_token_set: bool,
    initiator: Option<Uuid>,
    made: &Mutex<Created>,
    progress: impl Fn(StepState),
) -> Result<UpgradeReport, UpgradeError> {
    for id in StepId::ALL {
        progress(StepState {
            id,
            status: StepStatus::Pending,
            message: None,
        });
    }
    let mut t = Tracker {
        progress: &progress,
        step: StepId::Check,
        created: made,
        fail_at: input.fail_at,
    };
    match go(&input, local, data_dir, admin_token_set, initiator, &mut t).await {
        Ok(r) => Ok(r),
        Err(msg) => {
            let message = scrub(&msg, &input.passwords());
            progress(StepState {
                id: t.step,
                status: StepStatus::Failed,
                message: Some(message.clone()),
            });
            Err(UpgradeError {
                step: t.step,
                created: *made.lock().expect("upgrade lock"),
                message,
            })
        }
    }
}

fn scrub(msg: &str, secrets: &[String]) -> String {
    let mut out = msg.to_owned();
    for s in secrets {
        out = out.replace(s.as_str(), "***");
    }
    out
}

async fn go<F: Fn(StepState)>(
    input: &UpgradeInput,
    local: &Store,
    data_dir: &Path,
    admin_token_set: bool,
    initiator: Option<Uuid>,
    t: &mut Tracker<'_, F>,
) -> Result<UpgradeReport, String> {
    t.start(StepId::Check)?;
    let plan = steps::check(input, local, data_dir, admin_token_set).await?;
    t.done(Some(plan.summary()));

    t.start(StepId::Roles)?;
    let roles = steps::roles(&plan.pg, t.created).await?;
    t.done(None);

    t.start(StepId::Database)?;
    steps::database(input, &plan.pg, t.created).await?;
    t.done(None);

    t.start(StepId::Keys)?;
    let kek = steps::write_kek(data_dir)?;
    t.created.lock().expect("upgrade lock").kek = true;
    let file = HostedFile {
        version: 1,
        database_url: plan.pg.role_url(&input.database, "forge_app", &roles.0),
        operator_database_url: plan
            .pg
            .role_url(&input.database, "forge_operator", &roles.1),
        kms: format!("local:{}", kek.display()),
        base_domain: input.public_host.trim().to_ascii_lowercase(),
        public_scheme: input.public_scheme.clone(),
        ui: UI.into(),
        default_tenant: input.tenant_slug.clone(),
        upgraded_at: chrono::Utc::now(),
        upgraded_from: data_dir.to_path_buf(),
    };
    let mut args = HostedArgs {
        public_scheme: String::new(),
        ui: String::new(),
        ..HostedArgs::default()
    };
    state_file::apply(&mut args, &file);
    let state = startup::prepare(&args)
        .await
        .map_err(|e| format!("{e:#}"))?;
    // Also when a step crashes.
    let _stop = state.shutdown.clone().drop_guard();
    hosted_steps(input, local, data_dir, initiator, t, &plan, &state, &file).await
}

#[allow(clippy::too_many_arguments)]
async fn hosted_steps<F: Fn(StepState)>(
    input: &UpgradeInput,
    local: &Store,
    data_dir: &Path,
    initiator: Option<Uuid>,
    t: &mut Tracker<'_, F>,
    plan: &steps::Plan,
    state: &crate::hosted::HostedState,
    file: &HostedFile,
) -> Result<UpgradeReport, String> {
    t.done(None);

    t.start(StepId::Tenant)?;
    let tenant = crate::hosted::operator_api::new_tenant(
        &state.deks,
        &state.store.operator(),
        &forge_store::NewTenant {
            slug: input.tenant_slug.clone(),
            name: input.tenant_name.trim().to_owned(),
            external_ref: None,
            policy: plan.policy.clone(),
            inbound_choice: forge_core::InboundChoice {
                oauth: true,
                external_jwt: false,
                api_key: true,
            },
        },
    )
    .await
    .map_err(|e| {
        format!(
            "creating the tenant: {}",
            crate::hosted::operator_api::op_error_text(&e)
        )
    })?;
    t.done(None);

    t.start(StepId::Copy)?;
    let copied = copy::copy(local, state, tenant.id, plan).await?;
    let operator = match initiator {
        Some(id) => Some(copy::operator(local, state, id).await?),
        None => None,
    };
    t.done(Some(copied.summary()));

    t.start(StepId::Switch)?;
    let save = || state_file::save(data_dir, file).map_err(|e| format!("{e:#}"));
    if let Some(op) = operator {
        let switched = local
            .with_upgrade_admin(op.id, &op.username, &op.phc, save)
            .await
            .map_err(|e| e.to_string())
            .and_then(|result| result);
        if let Err(error) = switched {
            // An existing target database may outlive cleanup. Revoke the
            // newly provisioned operator after releasing the SQLite lock.
            state
                .store
                .operator()
                .disable_operator(&op.username)
                .await
                .map_err(|_| format!("{error}. Could not disable the new dashboard operator"))?;
            return Err(error);
        }
    } else {
        save()?;
    }
    t.done(None);

    let origin = format!("{}://{}", file.public_scheme, file.base_domain);
    Ok(UpgradeReport {
        operator_setup: initiator.is_none().then(|| {
            "On the server, run `mcp-forge operator add USERNAME --admin` with the same data directory to create the first dashboard operator.".into()
        }),
        replacement_keys: copied.replacement_keys,
        disabled_tools: copied.disabled_tools,
        reconnect_apps: plan.reconnect_apps.clone(),
        portal_url: format!("{origin}/t/{}/", input.tenant_slug),
        console_url: format!("{origin}/"),
    })
}

/// Removes what a failed run made: the database and the roles if it
/// created them, and the key file. Refused once `hosted.json` exists.
pub async fn clean_up(
    input: &UpgradeInput,
    data_dir: &Path,
    created: &Created,
) -> Result<(), String> {
    if data_dir.join(state_file::FILE_NAME).exists() {
        return Err("the upgrade finished; there is nothing to clean up".into());
    }
    steps::clean_up(input, created)
        .await
        .map_err(|m| scrub(&m, &input.passwords()))?;
    if created.kek {
        match std::fs::remove_file(data_dir.join(KEK_FILE)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("removing {KEK_FILE}: {e}")),
        }
    }
    Ok(())
}
