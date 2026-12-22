//! Explicit, revision-bound releases of the configured home tenant's projects.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::{Path, State};
use axum::http::Method;
use axum::routing::{get, post};
use axum::{Json, Router};
use forge_core::{
    is_secret_name, merge_overrides, AuthKind, ParamLocation, Tenant, TenantId, ToolDef, ToolInput,
    ToolKind, ValidationErrors,
};
use forge_store::{managed_projects::SourceLock, StoreError, TenantStore, STALE_INSTANCE};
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

/// What an operator may still change on a linked project in the builder: its
/// own name and settings, its allowed tool overrides, and removing it. The
/// source project owns everything else, so a new route is refused until it
/// is listed here.
pub(crate) fn check_edit(method: &Method, route: &str) -> OpResult<()> {
    if method == Method::GET || method == Method::HEAD {
        return Ok(());
    }
    let Some((_, rest)) = route.split_once("/projects/{project_id}") else {
        return Ok(());
    };
    match rest {
        ""
        | "/settings"
        | "/tools/{tool_id}/test"
        | RESET
        | "/db-connections/{conn_id}/test"
        | "/prompts/{prompt_id}/render" => Ok(()),
        _ => Err(OpError::Linked),
    }
}

const RESET: &str = "/tools/{tool_id}/overrides/reset";

pub(crate) fn is_reset(route: &str) -> bool {
    route.ends_with(RESET)
}

/// The scopes changing a linked project's overrides needs.
pub(crate) fn need_override(op: &Operator) -> OpResult<()> {
    op.need("tenants:read")?;
    op.need("projects:write")
}

/// The release a linked project is on.
struct Release {
    version: i32,
    doc: doc::TemplateDoc,
    tools: BTreeMap<String, ToolInput>,
}

async fn release(s: &HostedState, ts: &TenantStore, project: Uuid) -> OpResult<Release> {
    let inst = ts
        .instance_for_project(project)
        .await?
        .ok_or(StoreError::NotFound("linked project"))?;
    let v = s
        .store
        .operator()
        .get_version(inst.template_id, inst.version)
        .await?;
    let bad = |e| OpError::Internal(format!("stored release doesn't parse: {e}"));
    let doc = doc::parse_template(v.document.as_deref().unwrap_or_default()).map_err(bad)?;
    let tools = doc::render(&doc, &inst.variables)
        .map_err(bad)?
        .tools
        .into_iter()
        .map(|t| (t.key.unwrap_or_else(|| t.input.name.clone()), t.input))
        .collect();
    Ok(Release {
        version: inst.version,
        doc,
        tools,
    })
}

/// What the dashboard shows of a linked project: its source, its release
/// and, per tool key, the published values and what may be overridden.
pub(crate) async fn metadata(
    s: &HostedState,
    ts: &TenantStore,
    project: Uuid,
    source: Uuid,
) -> OpResult<Value> {
    let r = release(s, ts, project).await?;
    let held = ts.setup_preferences(project).await?;
    let mut tools = serde_json::Map::new();
    for t in ts.list_tools(project).await? {
        let Some((_, key)) = t.source.template_key() else {
            continue;
        };
        let Some(input) = r.tools.get(key) else {
            continue;
        };
        tools.insert(
            key.to_owned(),
            json!({
                "tool_id": t.id,
                "inherited": {
                    "enabled": input.enabled,
                    "description": input.description,
                    "tags": input.tags,
                    "response_shape": input.response_shape,
                    "require_approval": input.require_approval,
                },
                "overridable": doc::tool_overridable(&r.doc, key, &t.kind),
                "setup_enabled": held.get(&t.id),
            }),
        );
    }
    Ok(json!({ "source_id": source, "version": r.version, "tools": tools }))
}

/// Changes a linked project's tool with `patch`, which gets its current
/// values (with the tenant's choice of `enabled`) and the fields it may
/// set. The changed fields become the tenant's.
pub(crate) async fn override_tool(
    s: &HostedState,
    ts: &TenantStore,
    project: Uuid,
    tool: &ToolDef,
    patch: impl FnOnce(&mut ToolInput, &BTreeSet<String>) -> Result<(), ValidationErrors>,
) -> OpResult<ToolDef> {
    let r = release(s, ts, project).await?;
    let key = template_key(tool)?;
    let allowed = doc::tool_overridable(&r.doc, key, &tool.kind);
    let changed = ts
        .edit_linked_tool(project, tool.id, r.version, |t| {
            let before = t.input();
            let mut after = before.clone();
            patch(&mut after, &allowed)?;
            for f in forge_core::changed_fields(&before, &after) {
                t.overrides.fields.insert(f.to_owned());
            }
            set_input(t, after);
            Ok(())
        })
        .await?;
    Ok(changed)
}

#[derive(Deserialize)]
pub(crate) struct ResetBody {
    /// Every override when absent.
    fields: Option<BTreeSet<String>>,
}

/// Puts the published values back for the given overrides.
pub(crate) async fn reset(
    s: &HostedState,
    ts: &TenantStore,
    project: Uuid,
    tool: Uuid,
    body: ResetBody,
) -> OpResult<ToolDef> {
    let r = release(s, ts, project).await?;
    let current = ts.get_tool(project, tool).await?;
    let published = r
        .tools
        .get(template_key(&current)?)
        .ok_or(StoreError::Conflict(STALE_INSTANCE.into()))?;
    let changed = ts
        .edit_linked_tool(project, tool, r.version, |t| {
            match &body.fields {
                None => t.overrides.fields.clear(),
                Some(fields) => t.overrides.fields.retain(|f| !fields.contains(f)),
            }
            // The release names its auth and connection; the stored tool
            // already points at the tenant's own.
            let base = ToolInput {
                kind: t.kind.clone(),
                ..published.clone()
            };
            let input = merge_overrides(&t.input(), &t.overrides, &base);
            set_input(t, input);
            Ok(())
        })
        .await?;
    s.changes.notify(project);
    Ok(changed)
}

fn template_key(tool: &ToolDef) -> OpResult<&str> {
    tool.source
        .template_key()
        .map(|(_, key)| key)
        .ok_or_else(|| OpError::Internal("a linked project's tool has no source key".into()))
}

fn set_input(t: &mut ToolDef, input: ToolInput) {
    t.name = input.name;
    t.description = input.description;
    t.kind = input.kind;
    t.enabled = input.enabled;
    t.tags = input.tags;
    t.response_shape = input.response_shape;
    t.require_approval = input.require_approval;
}

/// After a tenant's secrets changed: turns the tools of its linked projects
/// off or back on, from the release each is on. A release its policy no
/// longer allows only turns tools off. The secret itself is already saved,
/// so a failure is logged and not returned.
pub(crate) async fn recheck_secrets(s: &HostedState, tenant: TenantId) {
    let ts = s.store.tenant(tenant);
    let all = async {
        let t = s.store.operator().get_tenant(tenant).await?;
        OpResult::Ok((t, ts.list_projects().await?))
    };
    let (t, projects) = match all.await {
        Ok(found) => found,
        Err(e) => {
            tracing::error!(error = %e.describe(), "could not recheck linked projects");
            return;
        }
    };
    for p in projects {
        match ts.managed_source(p.id).await {
            Ok(None) => continue,
            Ok(Some(_)) => {}
            Err(e) => {
                tracing::error!(project = %p.id, error = %e, "could not recheck a linked project");
                continue;
            }
        }
        if let Err(e) = resync(s, &t, &ts, p.id).await {
            tracing::warn!(tenant = %t.slug, project = %p.slug, error = %e.describe(), "linked project not re-enabled after a secret change");
            if let Err(e) = ts.hold_tools_without_secret(p.id).await {
                tracing::error!(project = %p.id, error = %e, "could not turn off tools without their secret");
            }
        }
    }
}

/// Applies the release a linked project is already on again.
async fn resync(s: &HostedState, t: &Tenant, ts: &TenantStore, project: Uuid) -> OpResult<()> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let inst = ts
            .instance_for_project(project)
            .await?
            .ok_or(StoreError::NotFound("linked project"))?;
        let version = s
            .store
            .operator()
            .get_version(inst.template_id, inst.version)
            .await?;
        let result = rollout::sync_instance(
            s,
            t,
            project,
            &version,
            &inst.variables,
            &BTreeSet::new(),
            inst.keep_removed,
            false,
            Some((inst.version, &inst.variables)),
        )
        .await;
        match result {
            // A release landed meanwhile: apply that one.
            Err(OpError::Store(StoreError::Conflict(m))) if m == STALE_INSTANCE && attempt < 3 => {}
            other => return other.map(|_| ()),
        }
    }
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
