//! Step 6: each self-hosted project into the tenant, through its
//! `tools.yaml` (auth configs, connections, tools with their on/off state,
//! resources, prompts), plus settings, access keys and accounts. Secrets
//! are read once, sealed under the tenant with the same name, and the
//! references become `sealed:NAME`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use forge_core::{
    MemberRole, Project, ProjectInput, SecretCtx, SecretRef, SecretResolver, TenantId,
};
use forge_store::{ApiKeyInput, BundleParts, ConflictPolicy, NewTenantUser, Store, TenantStore};
use serde_json::Value;
use uuid::Uuid;

use super::steps::Plan;
use crate::hosted::HostedState;

/// Who the copied rows name as their creator.
const BY: &str = "upgrade";

/// A self-hosted project and its exported bundle.
pub(super) struct Source {
    pub project: Project,
    pub bundle: Value,
}

/// The project's `tools.yaml`, as JSON.
pub(super) async fn export(lt: &TenantStore, project: Uuid) -> Result<Value, String> {
    let yaml = crate::bundle::export_project(lt, project)
        .await
        .map_err(|e| format!("reading project: {e}"))?;
    serde_yaml_ng::from_str(&yaml).map_err(|e| format!("reading project: {e}"))
}

/// A secret reference (`env:` or `keyring:`) in a string, if it is one.
fn local_ref(s: &str) -> Option<SecretRef> {
    SecretRef::parse(s)
        .ok()
        .filter(|r| matches!(r.scheme(), "env" | "keyring"))
}

/// Calls `f` on every string in `v`.
fn strings(v: &mut Value, f: &mut impl FnMut(&mut String)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter_mut().for_each(|x| strings(x, f)),
        Value::Object(o) => o.values_mut().for_each(|x| strings(x, f)),
        _ => {}
    }
}

/// The parts of a bundle that hold secret references: auth configs,
/// connections and tool kinds.
fn secret_parts(bundle: &mut Value) -> Vec<&mut Value> {
    let mut out = Vec::new();
    let Value::Object(o) = bundle else {
        return out;
    };
    for (k, v) in o.iter_mut() {
        match k.as_str() {
            "auth_configs" | "db_connections" => out.push(v),
            "tools" => {
                if let Value::Array(tools) = v {
                    for t in tools {
                        if let Some(kind) = t.get_mut("kind") {
                            out.push(kind);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Every reference the bundle uses.
fn refs_in(bundle: &Value) -> BTreeSet<String> {
    let mut b = bundle.clone();
    let mut out = BTreeSet::new();
    for part in secret_parts(&mut b) {
        strings(part, &mut |s| {
            if local_ref(s).is_some() {
                out.insert(s.clone());
            }
        });
    }
    out
}

/// The references' values, read once, and their sealed names.
pub(super) struct Secrets {
    /// Reference → value; `None` when it can't be read or is empty.
    values: BTreeMap<String, Option<String>>,
    /// Reference → sealed name.
    names: BTreeMap<String, String>,
}

impl Secrets {
    pub(super) async fn read(projects: &[Source]) -> Self {
        let mut values = BTreeMap::new();
        for s in projects {
            for r in refs_in(&s.bundle) {
                if values.contains_key(&r) {
                    continue;
                }
                let parsed = SecretRef::parse(&r).expect("checked by local_ref");
                let ctx = SecretCtx {
                    project_id: s.project.id,
                };
                let v = forge_exec_http::DefaultSecretResolver
                    .resolve(&ctx, &parsed)
                    .await
                    .ok()
                    .filter(|v| !v.is_empty());
                values.insert(r, v);
            }
        }
        let mut names = BTreeMap::new();
        let mut taken = BTreeSet::new();
        for r in values.keys() {
            let base = sealed_name(SecretRef::parse(r).expect("checked").name());
            let mut name = base.clone();
            let mut n = 2;
            while !taken.insert(name.clone()) {
                name = format!("{}_{n}", &base[..base.len().min(60)]);
                n += 1;
            }
            names.insert(r.clone(), name);
        }
        Self { values, names }
    }

    pub(super) fn len(&self) -> usize {
        self.values.len()
    }

    /// References that can't be read.
    pub(super) fn missing(&self) -> Vec<String> {
        self.values
            .iter()
            .filter(|(_, v)| v.is_none())
            .map(|(r, _)| r.clone())
            .collect()
    }
}

/// A valid tenant secret name for a self-hosted one: letters, digits, `_`,
/// `.` and `-`, at most 64 characters.
fn sealed_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if out.is_empty() {
        out.push('_');
    }
    out
}

pub(super) struct Copied {
    pub disabled_tools: Vec<String>,
    pub replacement_keys: Vec<(String, String)>,
    projects: usize,
    keys: usize,
}

impl Copied {
    pub(super) fn summary(&self) -> String {
        let mut s = format!(
            "{} project(s) and {} access key(s) copied",
            self.projects, self.keys
        );
        if !self.disabled_tools.is_empty() {
            s.push_str(&format!("; turned off: {}", self.disabled_tools.join(", ")));
        }
        s
    }
}

/// Names (in `section`) whose entry uses a missing reference, or that
/// `also` picks out.
fn names_with(
    bundle: &Value,
    section: &str,
    missing: &BTreeSet<String>,
    also: impl Fn(&Value) -> bool,
) -> BTreeSet<String> {
    bundle[section]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            let mut i = (*item).clone();
            let mut uses_missing = false;
            strings(&mut i, &mut |s| uses_missing |= missing.contains(s));
            uses_missing || also(item)
        })
        .filter_map(|item| item["name"].as_str().map(str::to_owned))
        .collect()
}

/// Turns off tools whose secrets are missing or whose connection hosted
/// mode can't use; returns their names.
fn disable_broken(bundle: &mut Value, missing: &BTreeSet<String>) -> Vec<String> {
    let bad_auth = names_with(bundle, "auth_configs", missing, |_| false);
    // File databases live on this machine; hosted mode never opens them.
    let bad_conn = names_with(bundle, "db_connections", missing, |c| {
        matches!(c["driver"].as_str(), Some("sqlite" | "duckdb"))
    });
    let mut out = Vec::new();
    let Some(tools) = bundle["tools"].as_array_mut() else {
        return out;
    };
    for t in tools {
        let enabled = t["enabled"].as_bool().unwrap_or(true);
        let mut kind = t["kind"].clone();
        let mut own = false;
        strings(&mut kind, &mut |s| own |= missing.contains(s));
        let broken = own
            || t["auth"].as_str().is_some_and(|a| bad_auth.contains(a))
            || t["connection"]
                .as_str()
                .is_some_and(|c| bad_conn.contains(c));
        if broken && enabled {
            t["enabled"] = Value::Bool(false);
            if let Some(n) = t["name"].as_str() {
                out.push(n.to_owned());
            }
        }
    }
    out
}

pub(super) async fn copy(
    local: &Store,
    state: &HostedState,
    tenant: TenantId,
    plan: &Plan,
) -> Result<Copied, String> {
    let ts = state.store.tenant(tenant);
    for (r, v) in &plan.secrets.values {
        if let Some(v) = v {
            let name = &plan.secrets.names[r];
            state
                .secrets
                .put(tenant, name, v, Some(BY))
                .await
                .map_err(|e| format!("storing secret {name}: {e}"))?;
        }
    }
    let missing: BTreeSet<String> = plan.secrets.missing().into_iter().collect();
    let lt = local.local();
    let mut ids: HashMap<Uuid, Uuid> = HashMap::new();
    let mut out = Copied {
        disabled_tools: Vec::new(),
        replacement_keys: Vec::new(),
        projects: 0,
        keys: 0,
    };
    for src in &plan.projects {
        let p = &src.project;
        let mut bundle = src.bundle.clone();
        for name in disable_broken(&mut bundle, &missing) {
            out.disabled_tools.push(format!("{}/{name}", p.slug));
        }
        for part in secret_parts(&mut bundle) {
            strings(part, &mut |s| {
                if let Some(name) = plan.secrets.names.get(s.as_str()) {
                    *s = format!("sealed:{name}");
                }
            });
        }
        let yaml = serde_yaml_ng::to_string(&bundle).map_err(|e| e.to_string())?;
        let b =
            crate::bundle::parse_bundle(&yaml).map_err(|e| format!("project {}: {e}", p.slug))?;
        let tp = ts
            .create_project(&ProjectInput {
                name: p.name.clone(),
                slug: Some(p.slug.clone()),
            })
            .await
            .map_err(|e| format!("project {}: {e}", p.slug))?;
        ts.update_project_settings(tp.id, &p.settings)
            .await
            .map_err(|e| format!("project {} settings: {e}", p.slug))?;
        ts.import_bundle_parts(
            tp.id,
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
        .map_err(|e| format!("project {}: {e}", p.slug))?;
        for (key, hash) in lt.api_key_hashes(p.id).await.map_err(|e| e.to_string())? {
            ts.insert_api_key_hashed(tp.id, &key, &hash)
                .await
                .map_err(|e| format!("project {} key {}: {e}", p.slug, key.name))?;
            out.keys += 1;
        }
        if plan.admin_token_set {
            let (_, secret) = ts
                .create_api_key(
                    tp.id,
                    &ApiKeyInput {
                        name: "admin-token-replacement".into(),
                        tools: None,
                        expires_at: None,
                    },
                    Some(BY),
                    None,
                )
                .await
                .map_err(|e| format!("project {}: {e}", p.slug))?;
            out.replacement_keys.push((p.slug.clone(), secret));
        }
        ids.insert(p.id, tp.id);
        out.projects += 1;
    }
    for a in &plan.accounts {
        if a.admin {
            let member_id = Uuid::new_v4();
            let identity = state
                .store
                .operator()
                .upsert_identity(
                    crate::hosted::signin::LOCAL_ISSUER,
                    &format!("{}:{member_id}", tenant.0),
                    None,
                    None,
                )
                .await
                .map_err(|e| format!("admin {}: {e}", a.username))?;
            ts.add_local_member(
                member_id,
                identity.id,
                &a.username,
                MemberRole::Admin,
                BY,
                None,
            )
            .await
            .map_err(|e| format!("admin {}: {e}", a.username))?;
            if let Some(h) = &a.password_hash {
                ts.set_password_hash(member_id, h)
                    .await
                    .map_err(|e| format!("admin {}: {e}", a.username))?;
            }
        } else {
            let projects = a
                .projects
                .iter()
                .filter_map(|p| ids.get(p).copied())
                .collect();
            ts.add_user(
                &NewTenantUser {
                    contact_email: None,
                    login: a.username.clone(),
                    display_name: a.username.clone(),
                    projects: Some(projects),
                },
                BY,
            )
            .await
            .map_err(|e| format!("member {}: {e}", a.username))?;
        }
    }
    Ok(out)
}

/// Credentials inserted in Postgres, to revalidate at the final switch.
pub(super) struct CopiedOperator {
    pub id: Uuid,
    pub username: String,
    pub phc: String,
}

/// Recheck the administrator after the potentially long tenant copy. A
/// deleted or demoted initiator must stop the upgrade before hosted.json.
pub(super) async fn operator(
    local: &Store,
    state: &HostedState,
    id: Uuid,
) -> Result<CopiedOperator, String> {
    let user = local
        .get_user(id)
        .await
        .map_err(|e| format!("checking the upgrading account: {e}"))?;
    if user.role != forge_store::Role::Admin {
        return Err("the upgrading account is no longer an administrator".into());
    }
    let phc = local
        .password_hash(id)
        .await
        .map_err(|e| format!("reading the upgrading account: {e}"))?;
    if crate::login::check_username(&user.username).is_err() || !usable_password_hash(&phc) {
        return Err(
            "the upgrading administrator needs a valid username and password for dashboard sign-in"
                .into(),
        );
    }
    let scopes = forge_store::OPERATOR_SCOPES
        .iter()
        .map(|s| (*s).to_owned())
        .collect::<Vec<_>>();
    state
        .store
        .operator()
        .create_operator(&user.username, &phc, &scopes)
        .await
        .map_err(|_| "could not create the dashboard operator".to_owned())?;
    Ok(CopiedOperator {
        id,
        username: user.username,
        phc,
    })
}

fn usable_password_hash(phc: &str) -> bool {
    use argon2::password_hash::{PasswordHash, Salt};
    use argon2::{Algorithm, Params, Version, MIN_SALT_LEN};
    let Ok(hash) = PasswordHash::new(phc) else {
        return false;
    };
    hash.hash.is_some()
        && Algorithm::try_from(hash.algorithm).is_ok()
        && hash.version.map(Version::try_from).transpose().is_ok()
        && Params::try_from(&hash).is_ok()
        && hash.salt.is_some_and(|salt| {
            salt.decode_b64(&mut [0; Salt::MAX_LENGTH])
                .is_ok_and(|bytes| bytes.len() >= MIN_SALT_LEN)
        })
}
