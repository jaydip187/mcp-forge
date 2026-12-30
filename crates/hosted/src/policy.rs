//! What a tenant's bundle may contain, checked before import: no local
//! databases, no `full_access`, capabilities and egress allowlist honoured,
//! and every secret reference made a `sealed:` one.

use std::collections::{BTreeSet, HashMap};

use forge_core::{
    AccessMode, AuthConfigInput, AuthKind, DbConnectionInput, Driver, EgressMode, SecretRef,
    SqlMode, TenantPolicy, ToolInput, ToolKind,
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

/// `at` joined with `sub`: `tools[0].kind.base_url`, or just `kind.base_url`.
fn join(at: &str, sub: &str) -> String {
    if at.is_empty() {
        sub.to_owned()
    } else {
        format!("{at}.{sub}")
    }
}

/// Pushes an error at `path` unless `url`'s host passes the egress policy.
fn check_url(policy: &TenantPolicy, path: String, url: &str, errs: &mut Vec<PolicyError>) {
    if policy.egress.mode != EgressMode::Allowlist {
        return;
    }
    let message = match host_of(url) {
        Some(h) if policy.egress.allows(&h) => return,
        Some(h) => format!("{h} isn't on this workspace's egress allowlist"),
        None => "isn't a valid URL".into(),
    };
    errs.push(PolicyError { path, message });
}

/// One auth config against `policy`: its authorization and token URLs
/// must pass the egress allowlist. Paths are under `at` (empty for the
/// config itself).
pub fn check_auth_config(a: &AuthConfigInput, policy: &TenantPolicy, at: &str) -> Vec<PolicyError> {
    let mut errs = Vec::new();
    match &a.kind {
        // Each person connects their own account (portal → Connections).
        AuthKind::OAuth2AuthorizationCode {
            auth_url,
            token_url,
            ..
        } => {
            check_url(policy, join(at, "kind.auth_url"), auth_url, &mut errs);
            check_url(policy, join(at, "kind.token_url"), token_url, &mut errs);
        }
        AuthKind::OAuth2ClientCredentials { token_url, .. }
        | AuthKind::OAuth2TokenExchange { token_url, .. } => {
            check_url(policy, join(at, "kind.token_url"), token_url, &mut errs)
        }
        _ => {}
    }
    errs
}

/// One database connection against `policy`: network drivers only, the
/// `db_connections` capability (reported on `at`, or on `driver` for the
/// connection itself), no `full_access`, `curated_write` only with its
/// capability.
pub fn check_connection(
    c: &DbConnectionInput,
    policy: &TenantPolicy,
    at: &str,
) -> Vec<PolicyError> {
    let mut errs = Vec::new();
    let mut push = |path: String, message: &str| {
        errs.push(PolicyError {
            path,
            message: message.into(),
        })
    };
    let caps = &policy.capabilities;
    if matches!(c.driver, Driver::Sqlite | Driver::Duckdb) {
        push(
            join(at, "driver"),
            "this database driver isn't available in hosted mode",
        );
    } else if !caps.db_connections {
        push(
            if at.is_empty() {
                "driver".into()
            } else {
                at.to_owned()
            },
            "database connections aren't enabled for this workspace",
        );
    }
    match c.access_mode {
        AccessMode::FullAccess => push(
            join(at, "access_mode"),
            "full_access isn't allowed for tenants",
        ),
        AccessMode::CuratedWrite if !caps.curated_write => push(
            join(at, "access_mode"),
            "curated_write isn't enabled for this workspace",
        ),
        _ => {}
    }
    errs
}

/// One tool against `policy`: HTTP and GraphQL upstreams pass the egress
/// allowlist; the `run_sql` tool needs its capability.
pub fn check_tool(t: &ToolInput, policy: &TenantPolicy, at: &str) -> Vec<PolicyError> {
    let mut errs = Vec::new();
    match &t.kind {
        ToolKind::Http(h) => check_url(policy, join(at, "kind.base_url"), &h.base_url, &mut errs),
        ToolKind::Graphql(g) => {
            check_url(policy, join(at, "kind.endpoint"), &g.endpoint, &mut errs)
        }
        ToolKind::Sql(s) if s.mode == SqlMode::RunSql && !policy.capabilities.run_sql => {
            errs.push(PolicyError {
                path: join(at, "kind.mode"),
                message: "the run_sql exploration tool isn't enabled for this workspace".into(),
            })
        }
        _ => {}
    }
    errs
}

/// A secret reference saved directly (not from a bundle) must already be
/// a `sealed:` one: tenants' secrets live in the sealed store only. The
/// message never repeats the reference.
pub fn check_sealed(reference: &str, path: &str) -> Option<PolicyError> {
    if reference.starts_with("sealed:") {
        return None;
    }
    Some(PolicyError {
        path: path.to_owned(),
        message: "must be a `sealed:` reference here; set the secret in this workspace's secrets"
            .into(),
    })
}

/// The secret names these refer to.
pub fn secret_names(auths: &[AuthConfigInput], conns: &[DbConnectionInput]) -> BTreeSet<String> {
    let refs = auths.iter().map(|a| &a.secret_ref);
    refs.chain(conns.iter().map(|c| &c.dsn_ref))
        .map(|r| r.name().to_owned())
        .collect()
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
    for (i, a) in auths.iter().enumerate() {
        errs.extend(check_auth_config(a, policy, &format!("auth_configs[{i}]")));
    }
    for (i, c) in conns.iter().enumerate() {
        errs.extend(check_connection(c, policy, &format!("db_connections[{i}]")));
    }
    for (i, t) in tools.iter().enumerate() {
        errs.extend(check_tool(&t.input, policy, &format!("tools[{i}]")));
    }
    if !errs.is_empty() {
        return Err(errs);
    }

    let mut auth_secret = HashMap::new();
    for a in auths.iter_mut() {
        a.secret_ref = sealed(&a.secret_ref);
        auth_secret.insert(a.name.clone(), a.secret_ref.name().to_owned());
    }
    let mut conn_secret = HashMap::new();
    for c in conns.iter_mut() {
        c.dsn_ref = sealed(&c.dsn_ref);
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
        secrets_to_provide: secret_names(auths, conns).into_iter().collect(),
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
