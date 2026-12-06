//! What a tenant's bundle may contain, checked before import: no local
//! databases, no `full_access`, capabilities and egress allowlist honoured,
//! and every secret reference made a `sealed:` one.

use std::collections::{BTreeSet, HashMap};

use forge_core::{
    AccessMode, AuthConfigInput, AuthKind, DbConnectionInput, Driver, EgressMode, SecretRef,
    SqlMode, TenantPolicy, ToolKind,
};
use forge_store::BundleTool;
use serde::Serialize;

/// One reason a bundle can't be imported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PolicyError {
    /// Where in the bundle, like `db_connections[0].driver`.
    pub path: String,
    pub message: String,
}

/// What the import needs from the operator afterwards.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PolicyReport {
    /// Secret names the bundle refers to, sorted.
    pub secrets_to_provide: Vec<String>,
    /// Tools imported disabled because a secret they use isn't set.
    pub needs_setup: Vec<String>,
}

fn sealed(r: &SecretRef) -> SecretRef {
    SecretRef::parse(&format!("sealed:{}", r.name())).expect("names are already valid")
}

fn host_of(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()?
        .host_str()
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
}

/// Checks `policy` and rewrites secret references to `sealed:`. Tools whose
/// secret isn't in `set_secrets` are disabled and listed in the report.
pub fn check_bundle(
    auths: &mut [AuthConfigInput],
    conns: &mut [DbConnectionInput],
    tools: &mut [BundleTool],
    policy: &TenantPolicy,
    set_secrets: &BTreeSet<String>,
) -> Result<PolicyReport, Vec<PolicyError>> {
    let mut errs = Vec::new();
    let mut push = |path: String, message: String| errs.push(PolicyError { path, message });
    let caps = &policy.capabilities;
    let allows = |path: String, url: &str, push: &mut dyn FnMut(String, String)| {
        if policy.egress.mode != EgressMode::Allowlist {
            return;
        }
        match host_of(url) {
            Some(h) if policy.egress.allows(&h) => {}
            Some(h) => push(
                path,
                format!("{h} isn't on this workspace's egress allowlist"),
            ),
            None => push(path, "isn't a valid URL".into()),
        }
    };

    for (i, a) in auths.iter().enumerate() {
        match &a.kind {
            // Each person connects their own account (portal → Connections).
            AuthKind::OAuth2AuthorizationCode {
                auth_url,
                token_url,
                ..
            } => {
                allows(
                    format!("auth_configs[{i}].kind.auth_url"),
                    auth_url,
                    &mut push,
                );
                allows(
                    format!("auth_configs[{i}].kind.token_url"),
                    token_url,
                    &mut push,
                );
            }
            AuthKind::OAuth2ClientCredentials { token_url, .. }
            | AuthKind::OAuth2TokenExchange { token_url, .. } => allows(
                format!("auth_configs[{i}].kind.token_url"),
                token_url,
                &mut push,
            ),
            _ => {}
        }
    }
    for (i, c) in conns.iter().enumerate() {
        if matches!(c.driver, Driver::Sqlite | Driver::Duckdb) {
            push(
                format!("db_connections[{i}].driver"),
                "this database driver isn't available in hosted mode".into(),
            );
        } else if !caps.db_connections {
            push(
                format!("db_connections[{i}]"),
                "database connections aren't enabled for this workspace".into(),
            );
        }
        match c.access_mode {
            AccessMode::FullAccess => push(
                format!("db_connections[{i}].access_mode"),
                "full_access isn't allowed for tenants".into(),
            ),
            AccessMode::CuratedWrite if !caps.curated_write => push(
                format!("db_connections[{i}].access_mode"),
                "curated_write isn't enabled for this workspace".into(),
            ),
            _ => {}
        }
    }
    for (i, t) in tools.iter().enumerate() {
        match &t.input.kind {
            ToolKind::Http(h) => {
                allows(format!("tools[{i}].kind.base_url"), &h.base_url, &mut push)
            }
            ToolKind::Graphql(g) => {
                allows(format!("tools[{i}].kind.endpoint"), &g.endpoint, &mut push)
            }
            ToolKind::Sql(s) if s.mode == SqlMode::RunSql && !caps.run_sql => push(
                format!("tools[{i}].kind.mode"),
                "the run_sql exploration tool isn't enabled for this workspace".into(),
            ),
            _ => {}
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }

    let mut names = BTreeSet::new();
    let mut auth_secret = HashMap::new();
    for a in auths.iter_mut() {
        a.secret_ref = sealed(&a.secret_ref);
        names.insert(a.secret_ref.name().to_owned());
        auth_secret.insert(a.name.clone(), a.secret_ref.name().to_owned());
    }
    let mut conn_secret = HashMap::new();
    for c in conns.iter_mut() {
        c.dsn_ref = sealed(&c.dsn_ref);
        names.insert(c.dsn_ref.name().to_owned());
        conn_secret.insert(c.name.clone(), c.dsn_ref.name().to_owned());
    }
    let mut needs_setup = Vec::new();
    for t in tools.iter_mut() {
        let secret = t
            .auth
            .as_ref()
            .and_then(|a| auth_secret.get(a))
            .or_else(|| t.connection.as_ref().and_then(|c| conn_secret.get(c)));
        if secret.is_some_and(|s| !set_secrets.contains(s)) {
            t.input.enabled = false;
            needs_setup.push(t.input.name.clone());
        }
    }
    needs_setup.sort();
    Ok(PolicyReport {
        secrets_to_provide: names.into_iter().collect(),
        needs_setup,
    })
}

/// What a tenant admin's own bundle (portal self-service) may hold beyond
/// [`check_bundle`]: auth configs and HTTP, GraphQL and chain tools only
/// with the `http_tools` capability; SQL and NoSQL tools (even on a
/// connection the project already has) only with `db_connections`.
pub fn check_self_service(
    auths: &[AuthConfigInput],
    tools: &[BundleTool],
    caps: &forge_core::Capabilities,
) -> Vec<PolicyError> {
    let http = "needs the http_tools capability; ask your provider";
    let db = "needs the db_connections capability; ask your provider";
    let mut errs: Vec<PolicyError> = Vec::new();
    if !caps.http_tools {
        errs.extend((0..auths.len()).map(|i| PolicyError {
            path: format!("auth_configs[{i}]"),
            message: http.into(),
        }));
    }
    for (i, t) in tools.iter().enumerate() {
        let why = match t.input.kind {
            forge_core::ToolKind::Http(_)
            | forge_core::ToolKind::Graphql(_)
            | forge_core::ToolKind::Chain(_)
                if !caps.http_tools =>
            {
                http
            }
            forge_core::ToolKind::Sql(_) | forge_core::ToolKind::Nosql(_)
                if !caps.db_connections =>
            {
                db
            }
            _ => continue,
        };
        errs.push(PolicyError {
            path: format!("tools[{i}]"),
            message: why.into(),
        });
    }
    errs
}
