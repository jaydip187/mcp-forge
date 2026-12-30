//! Operator API routes for templates, versions and instances.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use forge_core::{Rollout, Tenant, ToolKind};
use forge_store::{NewTemplate, StoreError, TenantStore};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::doc::{parse_template, tool_overridable};
use super::rollout::{apply_update, require_published, sync_instance};
use crate::hosted::managed_projects::secret_names;
use crate::hosted::operator_api::{tenant, ImportBody, OpError, OpResult, Operator};
use crate::hosted::project_secrets::audit_choice;
use crate::hosted::HostedState;

pub fn router() -> Router<HostedState> {
    Router::new()
        .route("/templates", post(create).get(list))
        .route("/templates/{template}", get(get_one))
        .route(
            "/templates/{template}/versions",
            post(add_version).get(list_versions),
        )
        .route(
            "/templates/{template}/versions/{version}",
            get(get_version).delete(delete_version),
        )
        .route(
            "/templates/{template}/versions/{version}/publish",
            post(publish),
        )
        .route("/templates/{template}/rollout", get(rollout_status))
        .route("/templates/{template}/rollout/promote", post(promote))
        .route("/tenants/{tenant}/projects/{project}/update", post(update))
        .route(
            "/tenants/{tenant}/projects/{project}/instance",
            patch(patch_instance),
        )
        .route(
            "/tenants/{tenant}/projects/{project}/updates",
            get(list_updates),
        )
}

#[derive(Deserialize)]
struct CreateBody {
    slug: String,
    name: String,
    description: Option<String>,
    #[serde(default)]
    rollout: Rollout,
    stage: Option<forge_core::Stage>,
}

async fn create(
    op: Operator,
    State(s): State<HostedState>,
    Json(b): Json<CreateBody>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("templates:write")?;
    match (&b.rollout, &b.stage) {
        (Rollout::Staged, Some(st)) => st.validate()?,
        (Rollout::Staged, None) => {
            return Err(forge_core::ValidationErrors::single(
                "stage",
                "a staged rollout needs { canaries, percent }",
            )
            .into())
        }
        (_, Some(_)) => {
            return Err(forge_core::ValidationErrors::single(
                "stage",
                "only a staged rollout has a stage",
            )
            .into())
        }
        (_, None) => {}
    }
    let t = s
        .store
        .operator()
        .create_template(&NewTemplate {
            slug: b.slug,
            name: b.name,
            description: b.description,
            rollout: b.rollout,
            stage: b.stage,
        })
        .await?;
    tracing::info!(template = %t.slug, by = %op.name, "template created");
    Ok((StatusCode::CREATED, Json(json!(t))))
}

async fn list(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    op.need("templates:read")?;
    Ok(Json(json!(
        s.store.operator().standalone_templates().await?
    )))
}

async fn get_one(
    op: Operator,
    State(s): State<HostedState>,
    Path(tpl): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("templates:read")?;
    Ok(Json(json!(
        s.store.operator().standalone_template(&tpl).await?
    )))
}

#[derive(Deserialize)]
struct VersionBody {
    document: String,
    label: Option<String>,
    changelog: Option<String>,
}

/// Adds a draft; the document must pass the publish checks already.
async fn add_version(
    op: Operator,
    State(s): State<HostedState>,
    Path(tpl): Path<String>,
    Json(b): Json<VersionBody>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("templates:write")?;
    let store = s.store.operator();
    let t = store.standalone_template(&tpl).await?;
    parse_template(&b.document)?;
    let v = store
        .add_version(
            t.id,
            &b.document,
            b.label.as_deref(),
            b.changelog.as_deref(),
        )
        .await?;
    tracing::info!(template = %t.slug, version = v.version, by = %op.name, "template version added");
    Ok((StatusCode::CREATED, Json(json!(v))))
}

async fn list_versions(
    op: Operator,
    State(s): State<HostedState>,
    Path(tpl): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("templates:read")?;
    let store = s.store.operator();
    let t = store.standalone_template(&tpl).await?;
    Ok(Json(json!(store.list_versions(t.id).await?)))
}

async fn get_version(
    op: Operator,
    State(s): State<HostedState>,
    Path((tpl, n)): Path<(String, i32)>,
) -> OpResult<Json<Value>> {
    op.need("templates:read")?;
    let store = s.store.operator();
    let t = store.standalone_template(&tpl).await?;
    Ok(Json(json!(store.get_version(t.id, n).await?)))
}

async fn delete_version(
    op: Operator,
    State(s): State<HostedState>,
    Path((tpl, n)): Path<(String, i32)>,
) -> OpResult<StatusCode> {
    op.need("templates:write")?;
    let store = s.store.operator();
    let t = store.standalone_template(&tpl).await?;
    store.delete_draft(t.id, n).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn publish(
    op: Operator,
    State(s): State<HostedState>,
    Path((tpl, n)): Path<(String, i32)>,
) -> OpResult<Json<Value>> {
    op.need("templates:write")?;
    let store = s.store.operator();
    let t = store.standalone_template(&tpl).await?;
    let v = store.publish_version(t.id, n).await?;
    tracing::info!(template = %t.slug, version = n, by = %op.name, "template version published");
    super::rollout::trigger(&s, t.id);
    Ok(Json(json!(v)))
}

/// The latest published version, how many instances are on each version,
/// and whether a rollout is running.
async fn rollout_status(
    op: Operator,
    State(s): State<HostedState>,
    Path(tpl): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("templates:read")?;
    let store = s.store.operator();
    let t = store.standalone_template(&tpl).await?;
    let latest = store.latest_published(t.id).await?.map(|v| v.version);
    let counts: BTreeMap<String, i64> = store
        .instance_counts(t.id)
        .await?
        .into_iter()
        .map(|(v, n)| (v.to_string(), n))
        .collect();
    let stage = t
        .stage
        .as_ref()
        .filter(|_| t.rollout == Rollout::Staged)
        .map(|st| {
            let everyone = matches!((t.promoted_version, latest), (Some(p), Some(l)) if p >= l);
            json!({
                "canaries": st.canaries,
                "percent": st.percent,
                "promoted_version": t.promoted_version,
                "phase": if everyone { "everyone" } else { "canary" },
            })
        });
    Ok(Json(json!({
        "latest": latest,
        "instances": counts,
        "running": s.rollouts.is_running(t.id),
        "stage": stage,
    })))
}

/// Sends a staged template's latest published version to everyone.
async fn promote(
    op: Operator,
    State(s): State<HostedState>,
    Path(tpl): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("templates:write")?;
    let store = s.store.operator();
    let t = store.standalone_template(&tpl).await?;
    if t.rollout != Rollout::Staged {
        return Err(StoreError::Conflict("only a staged rollout can be promoted".into()).into());
    }
    let latest = store
        .latest_published(t.id)
        .await?
        .ok_or_else(|| StoreError::Conflict("no version is published yet".into()))?;
    let t = store.promote_template(t.id, latest.version).await?;
    tracing::info!(template = %t.slug, version = latest.version, by = %op.name, "staged rollout promoted");
    super::rollout::trigger(&s, t.id);
    Ok(Json(json!(t)))
}

/// `POST /tenants/{t}/projects` with `template`: a new project made from a
/// published template version.
pub(crate) async fn instantiate(
    op: &Operator,
    s: &HostedState,
    t: &Tenant,
    b: ImportBody,
    dry_run: bool,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("templates:read")?;
    let store = s.store.operator();
    let tpl = store
        .standalone_template(b.template.as_deref().unwrap_or_default())
        .await?;
    let version = match b.version {
        Some(n) => store.get_version(tpl.id, n).await?,
        None => store
            .latest_published(tpl.id)
            .await?
            .ok_or_else(|| StoreError::Conflict("the template has no published version".into()))?,
    };
    let version = require_published(version)?;
    let choice = b.choice.for_share();
    if !choice.is_empty() {
        let used = secret_names(version.document.as_deref().unwrap_or_default())?;
        choice.check(&used.into_iter().collect())?;
    }
    let ts = s.store.tenant(t.id);
    match ts.get_project_by_slug(&b.slug).await {
        Ok(_) => {
            return Err(StoreError::Conflict(format!(
                "a project `{}` already exists; update it instead",
                b.slug
            ))
            .into())
        }
        Err(StoreError::NotFound(_)) => {}
        Err(e) => return Err(e.into()),
    }
    let input = forge_core::ProjectInput {
        name: b.name.clone(),
        slug: Some(b.slug.clone()),
    };
    // Its owners come with it: the tenant can't change it in between, and
    // tools whose value was sent come up on.
    let project = if choice.is_empty() {
        ts.create_project(&input).await?
    } else {
        let by = op.creator();
        let owners = s.secrets.owner_change(t.id, &choice, &by).await?;
        ts.create_project_with_owners(&input, owners).await?
    };
    let result = async {
        let inst = ts
            .create_instance(
                project.id,
                tpl.id,
                version.version,
                &b.variables,
                b.rollout,
                b.keep_removed,
            )
            .await?;
        let applied = sync_instance(
            s,
            t,
            project.id,
            &version,
            &b.variables,
            &b.variables.keys().cloned().collect(),
            b.keep_removed,
            dry_run,
            None,
        )
        .await?;
        if !dry_run {
            ts.record_update(
                inst.id,
                None,
                version.version,
                true,
                &json!(applied.report),
                &op.creator(),
            )
            .await?;
        }
        OpResult::Ok((inst, applied))
    }
    .await;
    // A dry run (or a failed one) leaves no project behind.
    if dry_run || result.is_err() {
        ts.delete_project(project.id).await?;
    }
    let (inst, applied) = result?;
    if !dry_run {
        audit_choice(s, op, t, &project.slug, &choice).await;
        tracing::info!(tenant = %t.slug, project = %project.slug, template = %tpl.slug, version = version.version, by = %op.name, "template instantiated");
    }
    Ok((
        if dry_run {
            StatusCode::OK
        } else {
            StatusCode::CREATED
        },
        Json(json!({
            "project": { "id": project.id, "slug": project.slug, "name": project.name },
            "instance": inst,
            "report": applied.report,
            "policy": applied.policy,
            "dry_run": dry_run,
        })),
    ))
}

#[derive(Deserialize, Default)]
struct UpdateBody {
    to_version: Option<i32>,
    #[serde(default)]
    dry_run: bool,
}

async fn update(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, project)): Path<(String, String)>,
    body: Option<Json<UpdateBody>>,
) -> OpResult<Json<Value>> {
    op.need("tenants:write")?;
    let b = body.map(|Json(b)| b).unwrap_or_default();
    let t = tenant(&s, &t).await?;
    let p = s.store.tenant(t.id).get_project_by_slug(&project).await?;
    reject_managed_instance(&s.store.tenant(t.id), p.id).await?;
    let (from, to, applied) = apply_update(
        &s,
        &t,
        p.id,
        b.to_version,
        None,
        &op.creator(),
        b.dry_run,
        false,
    )
    .await?
    .ok_or_else(|| OpError::Internal("update without a result".into()))?;
    Ok(Json(json!({
        "from": from,
        "to": to,
        "report": applied.report,
        "policy": applied.policy,
        "dry_run": b.dry_run,
    })))
}

async fn reject_managed_instance(ts: &TenantStore, project: Uuid) -> OpResult<()> {
    if ts.managed_source(project).await?.is_some() {
        return Err(
            StoreError::Conflict("linked projects follow published releases".into()).into(),
        );
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RolloutSetting {
    Manual,
    Auto,
    /// Follow the template's setting.
    Template,
}

#[derive(Deserialize)]
struct InstancePatch {
    /// `null` unsets a variable.
    variables: Option<BTreeMap<String, Option<String>>>,
    rollout: Option<RolloutSetting>,
    keep_removed: Option<bool>,
}

/// Changes an instance's settings. New variables are applied at once (to
/// its current version); `rollout` and `keep_removed` apply from the next
/// update.
async fn patch_instance(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, project)): Path<(String, String)>,
    Json(b): Json<InstancePatch>,
) -> OpResult<Json<Value>> {
    op.need("tenants:write")?;
    let t = tenant(&s, &t).await?;
    let ts = s.store.tenant(t.id);
    let p = ts.get_project_by_slug(&project).await?;
    reject_managed_instance(&ts, p.id).await?;
    let inst = ts
        .instance_for_project(p.id)
        .await?
        .ok_or(StoreError::NotFound("template instance"))?;
    let report = match b.variables {
        Some(vars) => {
            let (_, _, applied) = apply_update(
                &s,
                &t,
                p.id,
                Some(inst.version),
                Some(vars),
                &op.creator(),
                false,
                false,
            )
            .await?
            .ok_or_else(|| OpError::Internal("update without a result".into()))?;
            json!(applied.report)
        }
        None => Value::Null,
    };
    let rollout = b.rollout.map(|r| match r {
        RolloutSetting::Manual => Some(Rollout::Manual),
        RolloutSetting::Auto => Some(Rollout::Auto),
        RolloutSetting::Template => None,
    });
    let inst = ts
        .update_instance_settings(p.id, None, rollout, b.keep_removed)
        .await?;
    Ok(Json(json!({ "instance": inst, "report": report })))
}

#[derive(Deserialize)]
struct UpdatesQuery {
    limit: Option<i64>,
}

async fn list_updates(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, project)): Path<(String, String)>,
    Query(q): Query<UpdatesQuery>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let t = tenant(&s, &t).await?;
    let ts = s.store.tenant(t.id);
    let p = ts.get_project_by_slug(&project).await?;
    Ok(Json(json!(
        ts.list_updates(p.id, q.limit.unwrap_or(50)).await?
    )))
}

/// The fields an instance may change on its tool `key`.
pub(crate) async fn overridable(
    s: &HostedState,
    ts: &TenantStore,
    project_id: Uuid,
    key: &str,
    kind: &ToolKind,
) -> OpResult<BTreeSet<String>> {
    let inst = ts
        .instance_for_project(project_id)
        .await?
        .ok_or(StoreError::NotFound("template instance"))?;
    let v = s
        .store
        .operator()
        .get_version(inst.template_id, inst.version)
        .await?;
    let doc = parse_template(v.document.as_deref().unwrap_or_default())
        .map_err(|e| OpError::Internal(format!("stored template version doesn't parse: {e}")))?;
    Ok(tool_overridable(&doc, key, kind))
}
