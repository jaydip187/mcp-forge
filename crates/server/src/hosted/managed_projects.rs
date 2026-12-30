//! Explicit, revision-bound releases of the configured home tenant's projects.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::{Path, Query, State};
use axum::http::{Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use forge_core::{
    is_secret_name, merge_overrides, AuthKind, ParamLocation, ProjectInput, Tenant, TenantId,
    TenantStatus, ToolDef, ToolInput, ToolKind, ValidationErrors,
};
use forge_hosted::ownership::SecretChoice;
use forge_store::{
    managed_projects::{Link, Links, SourceLock},
    StoreError, TenantStore, STALE_INSTANCE,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::operator_api::{audit, shape_check, tenant, OpError, OpResult, Operator};
use super::project_secrets::{audit_choice, need_values, ShareBody};
use super::templates::{doc, rollout};
use super::HostedState;
use crate::faults::run_to_end;

pub fn router() -> Router<HostedState> {
    Router::new()
        .route("/shared-projects", get(list_shared))
        .route("/shared-projects/{id}/preview", get(preview))
        .route("/shared-projects/{id}/assignments", get(list_assignments))
        .route("/tenants/{tenant}/assignments", post(assign))
        .route(
            "/tenants/{tenant}/assignments/{project_id}/retry",
            post(retry),
        )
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
    // Its first sync hasn't finished: no release to read yet.
    let started = ts.instance_for_project(project).await?;
    if started.is_some_and(|i| i.version == 0) {
        return Ok(json!({ "source_id": source, "version": 0, "tools": {} }));
    }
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

/// After a tenant's secrets changed: rechecks each of its projects.
pub(crate) async fn recheck_secrets(s: &HostedState, tenant: TenantId) {
    match s.store.tenant(tenant).list_projects().await {
        Ok(projects) => {
            for p in projects {
                recheck_project(s, tenant, p.id).await;
            }
        }
        Err(e) => tracing::error!(error = %e, "could not recheck linked projects"),
    }
}

/// Turns a linked project's tools off or back on by the secrets set now,
/// from the release it is on. A release the tenant's policy no longer allows
/// only turns tools off. The change that led here is already saved, so a
/// failure is logged and not returned.
pub(crate) async fn recheck_project(s: &HostedState, tenant: TenantId, project: Uuid) {
    let ts = s.store.tenant(tenant);
    let linked = async {
        if ts.managed_source(project).await?.is_none() {
            return Ok(None);
        }
        OpResult::Ok(Some(s.store.operator().get_tenant(tenant).await?))
    };
    let t = match linked.await {
        Ok(Some(t)) => t,
        Ok(None) => return,
        Err(e) => {
            tracing::error!(%project, error = %e.describe(), "could not recheck a linked project");
            return;
        }
    };
    if let Err(e) = resync(s, &t, &ts, project).await {
        tracing::warn!(tenant = %t.slug, %project, error = %e.describe(), "linked project not re-enabled after a secret change");
        if let Err(e) = ts.hold_tools_without_secret(project).await {
            tracing::error!(%project, error = %e, "could not turn off tools without their secret");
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

/// `applied`, `pending`, `setup_required` or `failed`, and why.
fn status(l: &Link) -> (&'static str, Value) {
    if l.version < l.latest {
        return match &l.failure {
            Some(report) => (
                "failed",
                serde_json::from_str(report).unwrap_or_else(|_| json!({ "error": report })),
            ),
            None => ("pending", Value::Null),
        };
    }
    if !l.held.is_empty() {
        let mut missing = [&l.missing_secrets[..], &l.missing_operator_secrets[..]].concat();
        missing.sort();
        let issue = json!({
            "error": format!("set {} to turn on {}", missing.join(", "), l.held.join(", ")),
            "secrets": l.missing_secrets,
            "operator_secrets": l.missing_operator_secrets,
            "tools": l.held,
        });
        return ("setup_required", issue);
    }
    ("applied", Value::Null)
}

fn row(l: &Link) -> Value {
    let (status, issue) = status(l);
    json!({
        "tenant": l.tenant, "project_id": l.project_id.0,
        "version": l.version, "status": status, "issue": issue,
    })
}

/// Project id → its link, for a tenant's project list.
pub(crate) async fn linked(s: &HostedState, t: TenantId) -> OpResult<BTreeMap<Uuid, Value>> {
    let links = s.store.operator().links(Links::InTenant(t)).await?;
    Ok(links
        .iter()
        .map(|l| {
            let (status, issue) = status(l);
            let v = json!({
                "source_id": l.source_id.0, "version": l.version,
                "status": status, "issue": issue,
            });
            (l.project_id.0, v)
        })
        .collect())
}

/// Rollouts skip a suspended tenant; once it's active again, brings its
/// linked projects up to date.
pub(crate) async fn catch_up_tenant(s: &HostedState, t: TenantId) {
    match s.store.operator().links(Links::InTenant(t)).await {
        Ok(links) => {
            for l in links.iter().filter(|l| l.version < l.latest) {
                rollout::trigger(s, l.template_id.0);
            }
        }
        Err(e) => tracing::error!(error = %e, "could not resume linked project updates"),
    }
}

/// The secrets a release or template version uses.
pub(crate) fn secret_names(document: &str) -> OpResult<Vec<String>> {
    let doc = doc::parse_template(document)
        .map_err(|e| OpError::Internal(format!("stored release doesn't parse: {e}")))?;
    Ok(doc.secrets.into_keys().collect())
}

#[derive(Deserialize)]
struct SharedQuery {
    tenant: Option<String>,
}

/// The home projects, for the Existing project choice of `tenant`.
async fn list_shared(
    op: Operator,
    State(s): State<HostedState>,
    Query(q): Query<SharedQuery>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let home = home(&s).await?;
    let target = match &q.tenant {
        Some(t) => Some(tenant(&s, t).await?.id),
        None => None,
    };
    let mut items = vec![];
    // A tenant isn't offered its own projects.
    if target != Some(home.id) {
        for p in s.store.operator().shared_projects(home.id, target).await? {
            let secrets = match &p.document {
                Some(d) => secret_names(d)?,
                None => vec![],
            };
            items.push(json!({
                "id": p.id, "name": p.name, "slug": p.slug, "version": p.version,
                "assigned": p.assigned, "secret_names": secrets,
            }));
        }
    }
    Ok(Json(json!({ "items": items })))
}

async fn list_assignments(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let home = home(&s).await?;
    s.store.tenant(home.id).get_project(id).await?;
    let links = s.store.operator().links(Links::OfSource(id)).await?;
    let items: Vec<Value> = links.iter().map(row).collect();
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
struct AssignBody {
    source_id: Uuid,
    /// The release the operator reviewed.
    version: i32,
    name: String,
    slug: String,
    #[serde(flatten)]
    choice: SecretChoice,
}

async fn active_tenant(s: &HostedState, key: &str) -> OpResult<Tenant> {
    let t = tenant(s, key).await?;
    if t.status != TenantStatus::Active {
        return Err(OpError::Inactive);
    }
    Ok(t)
}

/// Links a tenant to a shared project's latest release.
async fn assign(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
    Json(ShareBody(b)): Json<ShareBody<AssignBody>>,
) -> OpResult<(StatusCode, Json<Value>)> {
    need_override(&op)?;
    need_values(&op, &b.choice)?;
    let b = AssignBody {
        choice: b.choice.for_share(),
        ..b
    };
    let t = active_tenant(&s, &t).await?;
    run_to_end(assign_to(op, s, t, b)).await
}

/// Makes the link and records it, or removes it again after a failure.
async fn assign_to(
    op: Operator,
    s: HostedState,
    t: Tenant,
    b: AssignBody,
) -> OpResult<(StatusCode, Json<Value>)> {
    let made = assign_core(&s, &op, &t, &b).await;
    let (action, target, details) = match &made {
        Ok(v) => (
            "project.assign",
            v["project_id"].as_str().unwrap_or_default().to_owned(),
            json!({ "source_id": b.source_id, "version": b.version }),
        ),
        Err(e) => (
            "project.assign_failed",
            b.source_id.to_string(),
            json!({ "version": b.version, "issue": e.describe() }),
        ),
    };
    audit(&s, &op, action, t.id, &target, details).await;
    let made = made?;
    audit_choice(&s, &op, &t, &b.slug, &b.choice).await;
    Ok((StatusCode::CREATED, Json(made)))
}

async fn assign_core(
    s: &HostedState,
    op: &Operator,
    t: &Tenant,
    b: &AssignBody,
) -> OpResult<Value> {
    let home = home(s).await?;
    if t.id == home.id {
        return Err(
            ValidationErrors::single("tenant", "pick another tenant than My projects").into(),
        );
    }
    let store = s.store.operator();
    // Held until the first sync is done: releases and other assignments of
    // this project wait, so none can slip in between.
    let source = store.lock_source(home.id, b.source_id).await?;
    let Some(latest) = source.latest.as_ref() else {
        return Err(StoreError::Conflict("publish this project before assigning it".into()).into());
    };
    if latest.version != b.version {
        return Err(StoreError::Conflict(format!(
            "version {} was published meanwhile; review it and try again",
            latest.version
        ))
        .into());
    }
    let secrets = secret_names(latest.document.as_deref().unwrap_or_default())?;
    b.choice.check(&secrets.iter().cloned().collect())?;
    let ts = s.store.tenant(t.id);
    let input = ProjectInput {
        name: b.name.clone(),
        slug: Some(b.slug.clone()),
    };
    let project = ts
        .create_linked_project(&input, latest.template_id, b.source_id)
        .await?;
    let first = async {
        let inst = ts
            .instance_for_project(project.id)
            .await?
            .ok_or(StoreError::NotFound("linked project"))?;
        // Before the sync, so tools whose value was sent come up on.
        if !b.choice.is_empty() {
            s.secrets
                .save_choice(t.id, project.id, &b.choice, &op.creator())
                .await?;
        }
        let none = BTreeMap::new();
        let applied = rollout::sync_instance(
            s,
            t,
            project.id,
            latest,
            &none,
            &BTreeSet::new(),
            false,
            false,
            Some((0, &none)),
        )
        .await?;
        ts.record_update(
            inst.id,
            None,
            latest.version,
            true,
            &json!(applied.report),
            &op.creator(),
        )
        .await?;
        OpResult::Ok(())
    }
    .await;
    match first {
        Ok(()) => {}
        // A rollout already running reached the new link first, maybe before
        // the choice was saved.
        Err(OpError::Store(StoreError::Conflict(m))) if m == STALE_INSTANCE => {
            recheck_project(s, t.id, project.id).await;
        }
        Err(e) => {
            ts.delete_project(project.id).await?;
            return Err(e);
        }
    }
    drop(source);
    // A secret or a release may have changed while this ran.
    let l = link(s, t.id, project.id).await?;
    if l.version < l.latest {
        rollout::trigger(s, l.template_id.0);
    }
    tracing::info!(tenant = %t.slug, project = %project.slug, source = %b.source_id, version = b.version, by = %op.name, "shared project assigned");
    let (status, _) = status(&l);
    Ok(json!({
        "project_id": project.id, "version": l.version, "status": status, "secret_names": secrets,
    }))
}

async fn link(s: &HostedState, t: TenantId, project: Uuid) -> OpResult<Link> {
    let links = s.store.operator().links(Links::InTenant(t)).await?;
    links
        .into_iter()
        .find(|l| l.project_id.0 == project)
        .ok_or_else(|| StoreError::NotFound("assignment").into())
}

/// Tries the latest release again. A refusal is the row's status, not an
/// error of this request.
async fn retry(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, project)): Path<(String, Uuid)>,
) -> OpResult<Json<Value>> {
    need_override(&op)?;
    let t = active_tenant(&s, &t).await?;
    let before = link(&s, t.id, project).await?;
    let tried = if before.version == before.latest && !before.held.is_empty() {
        // Up to date, but a recheck after a secret was set may be missing.
        resync(&s, &t, &s.store.tenant(t.id), project).await
    } else {
        rollout::apply_update(&s, &t, project, None, None, &op.creator(), false, true)
            .await
            .map(|_| ())
    };
    match tried {
        Ok(_)
        | Err(
            OpError::Policy(_)
            | OpError::Store(
                StoreError::Validation(_) | StoreError::Conflict(_) | StoreError::Overrides(_),
            ),
        ) => {}
        Err(e) => return Err(e),
    }
    let l = link(&s, t.id, project).await?;
    audit(
        &s,
        &op,
        "project.retry",
        t.id,
        &project.to_string(),
        json!({ "version": l.latest, "status": status(&l).0 }),
    )
    .await;
    Ok(Json(row(&l)))
}

pub(super) async fn home(s: &HostedState) -> OpResult<forge_core::Tenant> {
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
