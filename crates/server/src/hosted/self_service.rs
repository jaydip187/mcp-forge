//! Tenant self-service (Phase 6b): with the `http_tools` or
//! `db_connections` capability, a tenant admin creates plain projects,
//! imports bundles into them (under the same policy check as operator
//! imports, plus the capability gate) and deletes them. Template-backed
//! projects and those using the operator's secrets stay the operator's.

use axum::extract::{Query, RawPathParams, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use forge_core::{Capabilities, Project};
use forge_hosted::ownership::SecretChoice;
use forge_store::{StoreError, TenantStore, PROVIDER_MANAGED};
use serde::Deserialize;
use serde_json::{json, Value};

use super::operator_api::{import_bundle, OpError};
use super::portal_api::{Portal, PortalError, PortalResult};
use super::HostedState;
use crate::faults::run_to_end;

/// What self-service this tenant has, for the portal.
pub(crate) fn offered(caps: &Capabilities) -> Value {
    json!({ "http_tools": caps.http_tools, "db_connections": caps.db_connections })
}

fn allowed(p: &Portal) -> PortalResult<()> {
    p.admin()?;
    let caps = &p.site.tenant.policy.capabilities;
    if caps.http_tools || caps.db_connections {
        Ok(())
    } else {
        Err(PortalError::Forbidden)
    }
}

/// The project, if the tenant may change it: not from a template, and no
/// secret of it is the operator's. A tenant who could point such a project at
/// its own address would be sent the value.
///
/// For imports this is only the early answer, which dry runs get too: the
/// store decides again under the project's lock, and refuses the operator's
/// secrets to a project the tenant has imported into
/// ([`TenantStore::import_bundle_as_tenant`]).
async fn own_project(ts: &TenantStore, slug: &str) -> PortalResult<Project> {
    let project = ts.get_project_by_slug(slug).await?;
    if ts.instance_for_project(project.id).await?.is_some() {
        return Err(StoreError::Conflict(
            "this MCP server comes from a template your provider manages".into(),
        )
        .into());
    }
    if ts.provider_managed(project.id).await? {
        return Err(StoreError::Conflict(PROVIDER_MANAGED.into()).into());
    }
    Ok(project)
}

fn project_param(params: &RawPathParams) -> String {
    params
        .iter()
        .find(|(k, _)| *k == "project")
        .map(|(_, v)| v.to_owned())
        .unwrap_or_default()
}

pub fn router() -> Router<HostedState> {
    let mut r = Router::new();
    for prefix in ["", "/t/{tenant}"] {
        let p = format!("{prefix}/portal/api");
        r = r
            .route(&format!("{p}/projects"), post(create))
            .route(
                &format!("{p}/projects/{{project}}"),
                axum::routing::delete(delete),
            )
            .route(&format!("{p}/projects/{{project}}/import"), post(import));
    }
    r
}

#[derive(Deserialize)]
struct NewProject {
    slug: String,
    name: String,
}

async fn create(
    State(s): State<HostedState>,
    p: Portal,
    Json(b): Json<NewProject>,
) -> PortalResult<(StatusCode, Json<Value>)> {
    allowed(&p)?;
    p.write()?;
    let project = p
        .store(&s)
        .create_project(&forge_core::ProjectInput {
            name: b.name,
            slug: Some(b.slug),
        })
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": project.id, "slug": project.slug, "name": project.name })),
    ))
}

#[derive(Deserialize)]
struct ImportBody {
    bundle: String,
    #[serde(default)]
    conflict: forge_store::ConflictPolicy,
}

#[derive(Deserialize)]
struct ImportQuery {
    dry_run: Option<bool>,
}

async fn import(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
    Query(q): Query<ImportQuery>,
    Json(b): Json<ImportBody>,
) -> PortalResult<Json<Value>> {
    allowed(&p)?;
    p.write()?;
    let project = own_project(&p.store(&s), &project_param(&params)).await?;
    // The project may be deleted meanwhile, and then the import makes it.
    let (_, v, _) = run_to_end(async move {
        import_bundle(
            &s,
            &p.site.tenant,
            &project.slug,
            &project.name,
            &b.bundle,
            b.conflict,
            q.dry_run.unwrap_or(true),
            &p.actor(),
            true,
            SecretChoice::default(),
        )
        .await
    })
    .await
    .map_err(PortalError::from)?;
    Ok(Json(v))
}

async fn delete(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    allowed(&p)?;
    p.write()?;
    let ts = p.store(&s);
    let project = own_project(&ts, &project_param(&params)).await?;
    ts.delete_project(project.id)
        .await
        .map_err(|e| PortalError::from(OpError::from(e)))?;
    s.changes.notify(project.id);
    Ok(StatusCode::NO_CONTENT)
}
