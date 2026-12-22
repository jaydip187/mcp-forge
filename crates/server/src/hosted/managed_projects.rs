//! Explicit, revision-bound releases of the configured home tenant's projects.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use forge_core::{is_secret_name, AuthKind, ParamLocation, ToolKind, ValidationErrors};
use forge_store::{managed_projects::SourceLock, StoreError};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::operator_api::{audit, shape_check, OpError, OpResult, Operator};
use super::templates::{doc, rollout};
use super::HostedState;

pub fn router() -> Router<HostedState> {
    Router::new()
        .route("/shared-projects/{id}/preview", get(preview))
        .route("/shared-projects/{id}/publish", post(publish))
}

async fn home(s: &HostedState) -> OpResult<forge_core::Tenant> {
    let slug = s
        .cfg
        .default_tenant
        .as_deref()
        .ok_or(StoreError::NotFound("home tenant"))?;
    Ok(s.store.operator().tenant_by_slug(slug).await?)
}

struct Snapshot {
    value: Value,
    document: String,
    revision: String,
    changed: bool,
}

fn credential(name: &str) -> bool {
    is_secret_name(name) || name.eq_ignore_ascii_case("key")
}

// Vendor authentication headers often carry opaque values. Match whole
// header words, including the actual upstream spelling when aliased.
fn credential_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(lower.as_str(), "idempotency-key" | "x-idempotency-key") {
        return false;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| matches!(word, "key" | "auth" | "signature"))
}

fn inline_secret(v: &Value) -> bool {
    match v {
        Value::Object(o) => o.iter().any(|(k, v)| credential(k) || inline_secret(v)),
        Value::Array(a) => a.iter().any(inline_secret),
        Value::String(s) => {
            let lower = s.trim_start().to_ascii_lowercase();
            lower.starts_with("bearer ") || lower.starts_with("basic ")
        }
        _ => false,
    }
}

fn has_credentials(endpoint: &str) -> bool {
    url::Url::parse(endpoint).is_ok_and(|url| url.query_pairs().any(|(name, _)| credential(&name)))
}

fn validate(document: &str) -> OpResult<()> {
    let parsed = doc::parse_template(document)?;
    let bundle = doc::render(&parsed, &Default::default())?;
    for a in &bundle.auth_configs {
        a.validate()?;
        let inline = match &a.kind {
            AuthKind::OAuth2AuthorizationCode {
                auth_url,
                token_url,
                ..
            } => has_credentials(auth_url) || has_credentials(token_url),
            AuthKind::OAuth2ClientCredentials { token_url, .. }
            | AuthKind::OAuth2TokenExchange { token_url, .. } => has_credentials(token_url),
            _ => false,
        };
        if inline {
            return Err(ValidationErrors::single(
                "auth_configs",
                "remove credentials from OAuth URLs",
            )
            .into());
        }
    }
    for c in &bundle.db_connections {
        c.validate()?;
    }
    for r in &bundle.resources {
        r.validate()?;
    }
    for p in &bundle.prompts {
        p.validate()?;
    }
    for t in &bundle.tools {
        t.input.validate()?;
        if let ToolKind::Http(http) = &t.input.kind {
            if http.params.iter().any(|p| {
                p.fixed_value.as_ref().is_some_and(|v| {
                    credential(p.wire())
                        || credential(&p.name)
                        || (p.location == ParamLocation::Header
                            && (credential_header(p.wire()) || credential_header(&p.name)))
                        || inline_secret(v)
                })
            }) {
                return Err(ValidationErrors::single(
                    "tools",
                    "use an auth config for credentials",
                )
                .into());
            }
        }
    }
    shape_check(&bundle)?;
    crate::bundle::check_connections(Default::default(), &bundle)?;
    Ok(())
}

async fn snapshot(source: &mut SourceLock, id: Uuid) -> OpResult<Snapshot> {
    let definitions = source.definitions().await?;
    let value = doc::template_value(crate::bundle::managed_bundle(definitions)?)?;
    let document = value.to_string();
    // Never echo parser diagnostics that might include an inline credential.
    validate(&document).map_err(|_| {
        ValidationErrors::single(
        "project",
        "invalid shared definitions; use sealed secret references and remove inline credentials",
    )
    })?;
    let version = source.latest.as_ref().map_or(0, |v| v.version);
    let mut hash = Sha256::new();
    hash.update(id.as_bytes());
    hash.update(version.to_be_bytes());
    hash.update(document.as_bytes());
    let revision = hex::encode(hash.finalize());
    let changed = source.latest.as_ref().and_then(|v| v.document.as_ref()) != Some(&document);
    Ok(Snapshot {
        value,
        document,
        revision,
        changed,
    })
}

fn entries<'a>(doc: &'a Value, section: &str) -> BTreeMap<&'a str, &'a Value> {
    let key = if section == "tools" { "key" } else { "name" };
    doc[section]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| Some((v[key].as_str()?, v)))
        .collect()
}

async fn preview(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let mut source = s
        .store
        .operator()
        .lock_source(home(&s).await?.id, id)
        .await?;
    let draft = snapshot(&mut source, id).await?;
    let mut targets = BTreeSet::new();
    let mut overrides: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (tenant, key, fields) in source.targets().await? {
        if let Some(key) = key {
            overrides
                .entry(key)
                .or_default()
                .push(json!({"tenant":tenant,"fields":fields}));
        }
        targets.insert(tenant);
    }
    let previous: Value = match source.latest.as_ref().and_then(|v| v.document.as_deref()) {
        Some(doc) => serde_json::from_str(doc)
            .map_err(|_| OpError::Internal("invalid managed version".into()))?,
        None => Value::Null,
    };
    let mut changes = json!({});
    let mut removed_tools = vec![];
    for section in [
        "tools",
        "auth_configs",
        "db_connections",
        "resources",
        "prompts",
    ] {
        let old = entries(&previous, section);
        let new = entries(&draft.value, section);
        let mut added = vec![];
        let mut updated = vec![];
        let mut removed = vec![];
        for (key, v) in &new {
            match old.get(key) {
                None => added.push(&v["name"]),
                Some(before) if before != v => updated.push(&v["name"]),
                _ => {}
            }
        }
        for (key, v) in old {
            if !new.contains_key(key) {
                removed.push(&v["name"]);
                if section == "tools" {
                    removed_tools.push(json!({"key":key,"name":v["name"],
                        "overrides":overrides.remove(key).unwrap_or_default()}));
                }
            }
        }
        changes[section] = json!({"added":added,"updated":updated,"removed":removed});
    }
    let secret_names: BTreeSet<_> = draft.value["secrets"]
        .as_object()
        .into_iter()
        .flat_map(|s| s.keys())
        .collect();
    Ok(Json(json!({
        "revision":draft.revision, "version":source.latest.as_ref().map(|v|v.version),
        "changed":draft.changed, "changes":changes,"targets":targets,
        "removed_tools":removed_tools,"secret_names":secret_names
    })))
}

#[derive(Deserialize)]
struct Confirmation {
    revision: String,
}

async fn publish(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
    Json(body): Json<Confirmation>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    op.need("projects:write")?;
    op.need("templates:write")?;
    let tenant = home(&s).await?;
    let mut source = s.store.operator().lock_source(tenant.id, id).await?;
    if let Some(version) = source.accepted_version(&body.revision).await? {
        return Ok(Json(json!({"version":version})));
    }
    let draft = snapshot(&mut source, id).await?;
    if draft.revision != body.revision {
        return Err(StoreError::Conflict(
            "project changed; review the latest preview before publishing".into(),
        )
        .into());
    }
    if !draft.changed {
        return Ok(Json(
            json!({"version": source.latest.as_ref().map(|v|v.version)}),
        ));
    }
    let (template, version) = source.publish(&draft.revision, &draft.document).await?;
    rollout::trigger(&s, template);
    audit(
        &s,
        &op,
        "project.publish",
        tenant.id,
        &id.to_string(),
        json!({"version":version}),
    )
    .await;
    Ok(Json(json!({"version":version})))
}
