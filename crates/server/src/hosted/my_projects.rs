//! My projects → tenants: copy a home project into a tenant, or publish it
//! as a template version. Secrets travel by name only.

use std::collections::BTreeSet;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use forge_core::Tenant;
use forge_core::ValidationErrors;
use forge_hosted::ownership::SecretChoice;
use forge_store::{NewTemplate, StoreError, HOME_REF};
use serde::Deserialize;
use serde_json::{json, Value};

use super::operator_api::{import_bundle, tenant, OpError, OpResult, Operator};
use super::project_secrets::{audit_choice, need_values, ShareBody};
use super::HostedState;
use crate::faults::run_to_end;

pub fn router() -> Router<HostedState> {
    Router::new()
        .route("/tenants/{tenant}/projects/{project}/copy", post(copy))
        .route(
            "/tenants/{tenant}/projects/{project}/template",
            post(make_template),
        )
}

fn invalid(field: &str, msg: &str) -> OpError {
    ValidationErrors::single(field, msg).into()
}

/// The home tenant named in the path, or 422.
async fn home(s: &HostedState, key: &str) -> OpResult<Tenant> {
    let t = tenant(s, key).await?;
    // The built-in tenant, or an upgraded install's default tenant.
    let is_home = t.external_ref.as_deref() == Some(HOME_REF)
        || s.cfg.default_tenant.as_deref() == Some(t.slug.as_str());
    if !is_home {
        return Err(invalid(
            "tenant",
            "only projects in My projects can be copied or made into templates",
        ));
    }
    Ok(t)
}

/// `sealed:NAME` secret names a bundle refers to, sorted.
fn sealed_names(bundle_yaml: &str) -> Vec<String> {
    let v: Value = serde_yaml_ng::from_str(bundle_yaml).unwrap_or(Value::Null);
    let mut out = BTreeSet::new();
    for (list, field) in [
        ("auth_configs", "secret_ref"),
        ("db_connections", "dsn_ref"),
    ] {
        for item in v[list].as_array().into_iter().flatten() {
            if let Some(name) = item[field].as_str().and_then(|r| r.strip_prefix("sealed:")) {
                out.insert(name.to_owned());
            }
        }
    }
    out.into_iter().collect()
}

#[derive(Deserialize)]
struct CopyBody {
    tenant: String,
    slug: Option<String>,
    #[serde(flatten)]
    choice: SecretChoice,
}

#[derive(Deserialize)]
struct CopyQuery {
    /// Only tells the secrets and what the policy says.
    #[serde(default)]
    dry_run: bool,
}

async fn copy(
    op: Operator,
    State(s): State<HostedState>,
    Path((from, project)): Path<(String, String)>,
    Query(q): Query<CopyQuery>,
    Json(ShareBody(b)): Json<ShareBody<CopyBody>>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("projects:write")?;
    need_values(&op, &b.choice)?;
    let home = home(&s, &from).await?;
    let target = tenant(&s, &b.tenant).await?;
    if target.id == home.id {
        return Err(invalid("tenant", "pick another tenant than My projects"));
    }
    // Suspended and deleting tenants take no writes (as in the builder API).
    if target.status != forge_core::TenantStatus::Active {
        return Err(StoreError::Conflict(format!(
            "{} is {}, so it takes no new projects",
            target.slug,
            target.status.as_str()
        ))
        .into());
    }
    run_to_end(copy_to(op, s, home, target, project, b, q.dry_run)).await
}

/// Copies `project` of `home` to `target`. A dry run or a failure leaves
/// nothing there.
async fn copy_to(
    op: Operator,
    s: HostedState,
    home: Tenant,
    target: Tenant,
    project: String,
    b: CopyBody,
    dry_run: bool,
) -> OpResult<(StatusCode, Json<Value>)> {
    let hs = s.store.tenant(home.id);
    let src = hs.get_project_by_slug(&project).await?;
    let slug = b
        .slug
        .filter(|x| !x.trim().is_empty())
        .unwrap_or(src.slug.clone());
    let ts = s.store.tenant(target.id);
    match ts.get_project_by_slug(&slug).await {
        Ok(_) => {
            return Err(StoreError::Conflict(format!(
                "{} already has a project `{slug}`",
                target.slug
            ))
            .into())
        }
        Err(StoreError::NotFound(_)) => {}
        Err(e) => return Err(e.into()),
    }
    let yaml = crate::bundle::export_project(&hs, src.id).await?;
    let (_, out, choice) = import_bundle(
        &s,
        &target,
        &slug,
        &src.name,
        &yaml,
        forge_store::ConflictPolicy::Fail,
        dry_run,
        &op.creator(),
        false,
        b.choice,
    )
    .await?;
    let secrets = sealed_names(&yaml);
    if dry_run {
        let found = json!({ "secrets": secrets, "policy": out["policy"] });
        return Ok((StatusCode::OK, Json(found)));
    }
    let id: uuid::Uuid = serde_json::from_value(out["project"]["id"].clone())
        .map_err(|e| OpError::Internal(e.to_string()))?;
    if let Err(e) = ts.update_project_settings(id, &src.settings).await {
        ts.delete_project(id).await?;
        return Err(e.into());
    }
    let copied = ts.get_project(id).await?;
    audit_choice(&s, &op, &target, &copied.slug, &choice).await;
    tracing::info!(from = %src.slug, tenant = %target.slug, project = %copied.slug, by = %op.name, "My projects copy");
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "project": copied,
            "secrets": secrets,
            "policy": out["policy"],
        })),
    ))
}

#[derive(Deserialize)]
struct TemplateBody {
    template: String,
    name: Option<String>,
    changelog: Option<String>,
}

async fn make_template(
    op: Operator,
    State(s): State<HostedState>,
    Path((from, project)): Path<(String, String)>,
    Json(b): Json<TemplateBody>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("templates:write")?;
    let home = home(&s, &from).await?;
    let hs = s.store.tenant(home.id);
    let src = hs.get_project_by_slug(&project).await?;
    let yaml = crate::bundle::export_project(&hs, src.id).await?;
    let doc = super::templates::doc::template_from_bundle(&yaml)?;
    let store = s.store.operator();
    let tpl = match store.get_template(&b.template).await {
        Ok(_) => store.standalone_template(&b.template).await?,
        Err(StoreError::NotFound(_)) => {
            store
                .create_template(&NewTemplate {
                    slug: b.template.clone(),
                    name: b
                        .name
                        .clone()
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| src.name.clone()),
                    description: None,
                    rollout: Default::default(),
                    stage: None,
                })
                .await?
        }
        Err(e) => return Err(e.into()),
    };
    let v = store
        .add_version(tpl.id, &doc, None, b.changelog.as_deref())
        .await?;
    let v = store.publish_version(tpl.id, v.version).await?;
    super::templates::rollout::trigger(&s, tpl.id);
    tracing::info!(template = %tpl.slug, version = v.version, from = %src.slug, by = %op.name, "My projects template");
    let v = store.get_version(tpl.id, v.version).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "template": tpl, "version": v })),
    ))
}
