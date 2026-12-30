//! The secrets of one tenant project, as the operator manages them: who owns
//! each, and the values of the operator's own. No answer holds a value, and
//! the tenant's secrets are managed on their own routes.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use forge_core::{Project, SecretOwner, Tenant, ValidationErrors};
use forge_hosted::ownership::{check_secret_value, SecretChoice};
use forge_store::{ProjectSecret, SecretPlace, StoreError, TenantStore};
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};

use super::managed_projects::recheck_project;
use super::operator_api::{audit, check_restorable, tenant, OpResult, Operator, SecretBody};
use super::HostedState;

pub fn router() -> Router<HostedState> {
    Router::new()
        .route(
            "/tenants/{tenant}/projects/{project}/secrets",
            get(list).patch(choose),
        )
        .route(
            "/tenants/{tenant}/projects/{project}/secrets/{name}",
            put(set).delete(remove),
        )
        .route(
            "/tenants/{tenant}/projects/{project}/secrets/{name}/versions",
            get(versions),
        )
        .route(
            "/tenants/{tenant}/projects/{project}/secrets/{name}/restore",
            post(restore),
        )
}

/// The tenant project a route is about.
struct Target {
    tenant: Tenant,
    project: Project,
    ts: TenantStore,
}

impl Target {
    async fn find(s: &HostedState, t: &str, project: &str) -> OpResult<Self> {
        let tenant = tenant(s, t).await?;
        let ts = s.store.tenant(tenant.id);
        let project = ts.get_project_by_slug(project).await?;
        Ok(Self {
            tenant,
            project,
            ts,
        })
    }

    async fn secrets(&self) -> OpResult<Vec<ProjectSecret>> {
        Ok(self.ts.project_secrets(self.project.id).await?)
    }

    /// 404 for a name the project doesn't know, 409 for one the tenant
    /// manages.
    async fn operator_owned(&self, name: &str) -> OpResult<()> {
        let all = self.secrets().await?;
        let found = all.iter().find(|x| x.name == name);
        let found = found.ok_or(StoreError::NotFound("secret"))?;
        if found.owner == SecretOwner::Tenant {
            return Err(StoreError::Conflict(format!(
                "the tenant manages secret {name}: use `/tenants/{}/secrets/{name}`",
                self.tenant.slug
            ))
            .into());
        }
        Ok(())
    }

    async fn listing(&self) -> OpResult<Json<Value>> {
        let owners = self.ts.secret_owners(self.project.id).await?;
        let changed = self.ts.tenant_changed(self.project.id).await?;
        let secrets = self.secrets().await?;
        Ok(Json(json!({
            "new_secret_owner": owners.new,
            "tenant_changed": changed,
            "secrets": secrets,
        })))
    }

    /// After a change: turns tools off or back on, has clients pick it up and
    /// records it.
    async fn changed(&self, s: &HostedState, op: &Operator, action: &str, details: Value) {
        recheck_project(s, self.tenant.id, self.project.id).await;
        s.changes.notify(self.project.id);
        audit(s, op, action, self.tenant.id, &self.project.slug, details).await;
    }
}

/// The body of a request that shares a project, with a [`SecretChoice`].
pub(super) struct ShareBody<T>(pub(super) T);

// Read by hand: serde's own type errors quote what was sent, which may be a
// secret put in the wrong place, and a rejected request answers with that text.
impl<'de, T: DeserializeOwned> Deserialize<'de> for ShareBody<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Any input is a `Value`, so no error is made from it here.
        let body = Value::deserialize(d)?;
        // These errors are safe, and say which of the two fields is wrong.
        SecretChoice::deserialize(&body).map_err(D::Error::custom)?;
        serde_json::from_value(body).map(Self).map_err(|e| {
            let why = e.to_string();
            // Names a field of ours, nothing that was sent.
            if why.starts_with("missing field") {
                D::Error::custom(why)
            } else {
                D::Error::custom("a field has the wrong type or value")
            }
        })
    }
}

/// Setting values needs its own scope, on top of the route's.
pub(super) fn need_values(op: &Operator, choice: &SecretChoice) -> OpResult<()> {
    if choice.has_values() {
        op.need("secrets:write")?;
    }
    Ok(())
}

/// Records the choice a project was shared with, if one was made.
pub(super) async fn audit_choice(
    s: &HostedState,
    op: &Operator,
    tenant: &Tenant,
    project: &str,
    choice: &SecretChoice,
) {
    if !choice.is_empty() {
        let details = choice_details(choice);
        audit(s, op, OWNERS_CHANGED, tenant.id, project, details).await;
    }
}

const OWNERS_CHANGED: &str = "project.secret_owners";

async fn list(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, p)): Path<(String, String)>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    Target::find(&s, &t, &p).await?.listing().await
}

/// What the audit log records of a choice: names and owners, never values.
fn choice_details(choice: &SecretChoice) -> Value {
    let owners: serde_json::Map<String, Value> = choice
        .secrets
        .iter()
        .flatten()
        .map(|(name, pick)| (name.clone(), json!(pick.owner)))
        .collect();
    json!({
        "secrets": owners,
        "new_secret_owner": choice.new_secret_owner,
        "values_set": choice.given(),
    })
}

/// Changes owners, and sets the values sent along. What isn't sent stays.
async fn choose(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, p)): Path<(String, String)>,
    Json(choice): Json<SecretChoice>,
) -> OpResult<Json<Value>> {
    op.need("secrets:write")?;
    let target = Target::find(&s, &t, &p).await?;
    if choice.is_empty() {
        let nothing = "nothing to change: send `secrets`, `new_secret_owner` or both";
        return Err(ValidationErrors::single("secrets", nothing).into());
    }
    let known = target
        .secrets()
        .await?
        .into_iter()
        .map(|x| x.name)
        .collect();
    choice.check(&known)?;
    s.secrets
        .save_choice(target.tenant.id, target.project.id, &choice, &op.creator())
        .await?;
    target
        .changed(&s, &op, OWNERS_CHANGED, choice_details(&choice))
        .await;
    target.listing().await
}

async fn set(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, p, name)): Path<(String, String, String)>,
    Json(b): Json<SecretBody>,
) -> OpResult<Json<Value>> {
    op.need("secrets:write")?;
    let target = Target::find(&s, &t, &p).await?;
    target.operator_owned(&name).await?;
    check_secret_value(&b.value).map_err(|why| ValidationErrors::single("value", why))?;
    let (tenant, project) = (target.tenant.id, target.project.id);
    let version = s
        .secrets
        .put_operator(tenant, project, &name, &b.value, &op.creator())
        .await?;
    let details = json!({ "name": name });
    target.changed(&s, &op, "project.secret_set", details).await;
    Ok(Json(json!({ "name": name, "version": version })))
}

/// Removes the operator's value; the name stays the operator's.
async fn remove(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, p, name)): Path<(String, String, String)>,
) -> OpResult<StatusCode> {
    op.need("secrets:write")?;
    let target = Target::find(&s, &t, &p).await?;
    target.operator_owned(&name).await?;
    let place = SecretPlace::Project(target.project.id);
    if !target.ts.delete_secret_in(place, &name).await? {
        return Err(StoreError::NotFound("secret").into());
    }
    let details = json!({ "name": name });
    target
        .changed(&s, &op, "project.secret_deleted", details)
        .await;
    Ok(StatusCode::NO_CONTENT)
}

/// The versions of the operator's value; 404 if it isn't set. A name the
/// tenant manages has none here.
async fn versions(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, p, name)): Path<(String, String, String)>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let target = Target::find(&s, &t, &p).await?;
    let place = SecretPlace::Project(target.project.id);
    let versions = target.ts.secret_versions_in(place, &name).await?;
    if versions.is_empty() {
        return Err(StoreError::NotFound("secret").into());
    }
    Ok(Json(json!(versions)))
}

async fn restore(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, p, name)): Path<(String, String, String)>,
) -> OpResult<Json<Value>> {
    op.need("secrets:write")?;
    let target = Target::find(&s, &t, &p).await?;
    target.operator_owned(&name).await?;
    let place = SecretPlace::Project(target.project.id);
    let versions = target.ts.secret_versions_in(place, &name).await?;
    if versions.is_empty() {
        return Err(StoreError::NotFound("secret").into());
    }
    check_restorable(&name, &versions)?;
    let version = s
        .secrets
        .restore_operator(target.tenant.id, target.project.id, &name, &op.creator())
        .await?
        .ok_or_else(|| {
            StoreError::Conflict(format!("secret {name} has no previous version to restore"))
        })?;
    let details = json!({ "name": name });
    target
        .changed(&s, &op, "project.secret_restored", details)
        .await;
    Ok(Json(json!({ "name": name, "version": version })))
}
