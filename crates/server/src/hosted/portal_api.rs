//! The tenant portal's API (`{site}/portal/api`), for people signed in to
//! the tenant's site (3a). Writes need the session's CSRF token in
//! `X-CSRF-Token`. Admins manage the tenant; members see the MCP servers
//! they may use and their own connected apps. Every change goes through
//! the same code as the operator API's.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use axum::extract::{FromRequestParts, MatchedPath, Path, RawPathParams, Request, State};
use axum::http::request::Parts;
use axum::http::Method;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use forge_core::{Project, TenantId, ToolDef};
use forge_store::{StoreError, TenantStore};
use serde_json::{json, Value};

use super::operator_api::OpError;
use super::signin::{signed_in, Signed, Site};
use super::templates::doc::{parse_template, tool_overridable};
use super::{error, HostedState};
use crate::security::constant_time_eq;

/// A portal request's failure.
pub(crate) enum PortalError {
    SignedOut(String),
    Forbidden,
    Csrf,
    Op(OpError),
}

impl From<OpError> for PortalError {
    fn from(e: OpError) -> Self {
        Self::Op(e)
    }
}

impl From<StoreError> for PortalError {
    fn from(e: StoreError) -> Self {
        Self::Op(OpError::Store(e))
    }
}

impl IntoResponse for PortalError {
    fn into_response(self) -> Response {
        match self {
            Self::SignedOut(login) => (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": {
                    "code": "signed_out",
                    "message": "sign in first",
                    "login": login,
                } })),
            )
                .into_response(),
            Self::Forbidden => error(
                StatusCode::FORBIDDEN,
                "forbidden",
                "only an administrator of this workspace can do that",
            ),
            Self::Csrf => error(
                StatusCode::FORBIDDEN,
                "csrf",
                "send the session's CSRF token in X-CSRF-Token",
            ),
            Self::Op(e) => e.into_response(),
        }
    }
}

pub(crate) type PortalResult<T> = Result<T, PortalError>;

/// Someone signed in on this tenant's site.
pub(crate) struct Portal {
    pub site: Site,
    pub who: Signed,
    /// Whether the request carried the session's CSRF token.
    csrf_ok: bool,
}

impl Portal {
    pub fn admin(&self) -> PortalResult<()> {
        if self.who.member.role == forge_core::MemberRole::Admin {
            Ok(())
        } else {
            Err(PortalError::Forbidden)
        }
    }

    /// For requests that change something.
    pub fn write(&self) -> PortalResult<()> {
        if self.csrf_ok {
            Ok(())
        } else {
            Err(PortalError::Csrf)
        }
    }

    /// The audit actor for this person.
    pub fn actor(&self) -> String {
        format!("person:{}", self.who.identity.id)
    }

    pub fn store(&self, s: &HostedState) -> TenantStore {
        s.store.tenant(self.site.tenant.id)
    }

    /// A project by slug, if this person may use it (otherwise not found).
    pub async fn project(&self, s: &HostedState, slug: &str) -> PortalResult<Project> {
        let p = self.store(s).get_project_by_slug(slug).await?;
        if self.who.member.can_use(p.id) {
            Ok(p)
        } else {
            Err(StoreError::NotFound("project").into())
        }
    }
}

impl FromRequestParts<HostedState> for Portal {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, s: &HostedState) -> Result<Self, Response> {
        let site = Site::from_request_parts(parts, s).await?;
        let Some(who) = signed_in(s, &site, &parts.headers).await else {
            let back = format!("{}/", site.prefix());
            let login = format!(
                "{}/auth/login?next={}",
                site.prefix(),
                url::form_urlencoded::byte_serialize(back.as_bytes()).collect::<String>()
            );
            return Err(PortalError::SignedOut(login).into_response());
        };
        let csrf_ok = parts
            .headers
            .get("x-csrf-token")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|c| constant_time_eq(c.as_bytes(), who.csrf.as_bytes()));
        // Lets the audit layer name who made a change, and where.
        if let Some(slot) = parts.extensions.get::<PortalAudit>() {
            *slot.0.lock().expect("audit slot poisoned") =
                Some((format!("person:{}", who.identity.id), site.tenant.id));
        }
        Ok(Self { site, who, csrf_ok })
    }
}

/// Who changed something through the portal, and in which tenant (filled
/// by the [`Portal`] extractor for [`audit_layer`]).
#[derive(Clone, Default)]
pub(crate) struct PortalAudit(Arc<Mutex<Option<(String, TenantId)>>>);

/// Records every successful portal change in the admin audit log: actor
/// `person:{id}`, action `portal {METHOD} {route}`, the concrete path as
/// target, never the body.
pub(crate) async fn audit_layer(
    State(s): State<HostedState>,
    mut req: Request,
    next: Next,
) -> Response {
    let method = req.method().clone();
    if method == Method::GET || method == Method::HEAD {
        return next.run(req).await;
    }
    let slot = PortalAudit::default();
    req.extensions_mut().insert(slot.clone());
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_owned())
        .unwrap_or_default();
    let path = req.uri().path().to_owned();
    let resp = next.run(req).await;
    if !resp.status().is_success() {
        return resp;
    }
    let Some((who, tenant)) = slot.0.lock().ok().and_then(|g| g.clone()) else {
        return resp;
    };
    let route = route.strip_prefix("/t/{tenant}").unwrap_or(&route);
    if let Err(e) = s
        .store
        .operator()
        .record_audit(
            &who,
            &format!("portal {method} {route}"),
            Some(tenant),
            Some(&path),
            &json!({}),
        )
        .await
    {
        tracing::error!(error = %e, "could not record an admin audit entry");
    }
    resp
}

pub fn router() -> Router<HostedState> {
    let mut r = Router::new();
    for prefix in ["", "/t/{tenant}"] {
        let p = format!("{prefix}/portal/api");
        r = r
            .route(&format!("{p}/session"), get(session))
            .route(&format!("{p}/projects"), get(projects))
            .route(&format!("{p}/projects/{{project}}"), get(project))
            .route(
                &format!("{p}/projects/{{project}}/tools/{{tool}}"),
                patch(patch_tool),
            )
            .route(&format!("{p}/secrets"), get(list_secrets))
            .route(
                &format!("{p}/secrets/{{name}}"),
                put(put_secret).delete(delete_secret),
            )
            .route(
                &format!("{p}/secrets/{{name}}/versions"),
                get(secret_versions),
            )
            .route(
                &format!("{p}/secrets/{{name}}/restore"),
                post(restore_secret),
            )
            .route(
                &format!("{p}/projects/{{project}}/keys"),
                get(list_keys).post(create_key),
            )
            .route(&format!("{p}/keys/{{id}}"), delete(delete_key))
            .route(&format!("{p}/members"), get(list_members).post(add_member))
            .route(
                &format!("{p}/members/{{id}}"),
                patch(update_member).delete(remove_member),
            )
            .route(&format!("{p}/grants"), get(list_grants))
            .route(&format!("{p}/grants/{{id}}"), delete(revoke_grant))
            .route(&format!("{p}/calls"), get(list_calls));
    }
    r
}

fn param(params: &RawPathParams, name: &str) -> String {
    params
        .iter()
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_owned())
        .unwrap_or_default()
}

async fn session(State(s): State<HostedState>, p: Portal) -> Json<Value> {
    let admin = p.admin().is_ok();
    // Shown once: who reset this admin's password, and when.
    let notice = match p.store(&s).take_notice(p.who.member.id).await {
        Ok(n) => n.map(|(by, at)| json!({ "reset_by": by, "reset_at": at })),
        Err(e) => {
            tracing::error!(error = %e, "reading a reset notice");
            None
        }
    };
    Json(json!({
        "notice": notice,
        "tenant": { "slug": p.site.tenant.slug, "name": p.site.tenant.name },
        "person": {
            "email": p.who.identity.email,
            "name": p.who.identity.name,
        },
        "role": p.who.member.role,
        "csrf": p.who.csrf,
        "base": p.site.prefix(),
        "self_service": admin.then(|| super::self_service::offered(&p.site.tenant.policy.capabilities)),
        "pages": if admin {
            json!(["overview", "servers", "connections", "secrets", "members", "keys", "apps", "calls", "domains", "branding"])
        } else {
            json!(["overview", "servers", "connections", "apps", "calls"])
        },
    }))
}

/// What a project needs and offers, worked out once for list and detail.
struct Summary {
    tools: Vec<ToolDef>,
    /// Tool name → it can't work until a secret is set.
    blocked: BTreeSet<String>,
    /// Secret name → set?
    secrets: BTreeMap<String, bool>,
    /// From the template: secret descriptions and per-tool overridable fields.
    template: Option<(String, i32, super::templates::doc::TemplateDoc)>,
}

async fn summarize(s: &HostedState, ts: &TenantStore, p: &Project) -> PortalResult<Summary> {
    let tools = ts.list_tools(p.id).await?;
    let set: BTreeSet<String> = ts
        .list_secrets()
        .await?
        .into_iter()
        .map(|x| x.name)
        .collect();
    let sealed = |r: &forge_core::SecretRef| (r.scheme() == "sealed").then(|| r.name().to_owned());
    let mut by_auth = BTreeMap::new();
    let mut secrets = BTreeMap::new();
    for a in ts.list_auth_configs(p.id).await? {
        if let Some(n) = sealed(&a.secret_ref) {
            secrets.insert(n.clone(), set.contains(&n));
            by_auth.insert(a.id, n);
        }
    }
    for c in ts.list_connections(p.id).await? {
        if let Some(n) = sealed(&c.dsn_ref) {
            secrets.insert(n.clone(), set.contains(&n));
            by_auth.insert(c.id, n);
        }
    }
    let blocked = tools
        .iter()
        .filter(|t| {
            t.kind
                .auth_ref()
                .or(t.kind.connection_ref())
                .and_then(|id| by_auth.get(&id))
                .is_some_and(|n| !set.contains(n))
        })
        .map(|t| t.name.clone())
        .collect();
    let template = match ts.instance_for_project(p.id).await? {
        None => None,
        Some(inst) => {
            let op = s.store.operator();
            let t = op.get_template(&inst.template_id.to_string()).await?;
            let v = op.get_version(inst.template_id, inst.version).await?;
            let doc = parse_template(v.document.as_deref().unwrap_or_default()).map_err(|e| {
                OpError::Internal(format!("stored template version doesn't parse: {e}"))
            })?;
            Some((t.slug, inst.version, doc))
        }
    };
    Ok(Summary {
        tools,
        blocked,
        secrets,
        template,
    })
}

fn mcp_url(s: &HostedState, site: &Site, slug: &str) -> String {
    format!("{}/mcp/{slug}", site.origin(s))
}

async fn projects(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    let ts = p.store(&s);
    let mut out = Vec::new();
    for pr in ts.list_projects().await? {
        if !p.who.member.can_use(pr.id) {
            continue;
        }
        let sum = summarize(&s, &ts, &pr).await?;
        out.push(json!({
            "slug": pr.slug,
            "name": pr.name,
            "mcp_url": mcp_url(&s, &p.site, &pr.slug),
            "template": sum.template.as_ref().map(|(slug, v, _)| json!({ "slug": slug, "version": v })),
            "tools": sum.tools.len(),
            "enabled_tools": sum.tools.iter().filter(|t| t.enabled).count(),
            "needs_setup": sum.blocked.len(),
            "missing_secrets": sum.secrets.iter().filter(|(_, set)| !**set).map(|(n, _)| n).collect::<Vec<_>>(),
        }));
    }
    Ok(Json(json!(out)))
}

async fn project(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<Json<Value>> {
    let pr = p.project(&s, &param(&params, "project")).await?;
    let ts = p.store(&s);
    let sum = summarize(&s, &ts, &pr).await?;
    let tools: Vec<Value> = sum
        .tools
        .iter()
        .map(|t| {
            let overridable: Option<Vec<String>> = match (&sum.template, t.source.template_key()) {
                (Some((_, _, doc)), Some((_, key))) => {
                    Some(tool_overridable(doc, key, &t.kind).into_iter().collect())
                }
                _ => None,
            };
            json!({
                "name": t.name,
                "description": t.description,
                "enabled": t.enabled,
                "needs_setup": sum.blocked.contains(&t.name),
                "overridable": overridable,
            })
        })
        .collect();
    let describe = |n: &str| {
        sum.template
            .as_ref()
            .and_then(|(_, _, d)| d.secrets.get(n))
            .and_then(|slot| slot.description.clone())
    };
    let secrets: Vec<Value> = sum
        .secrets
        .iter()
        .map(|(n, set)| json!({ "name": n, "description": describe(n), "set": set }))
        .collect();
    Ok(Json(json!({
        "slug": pr.slug,
        "name": pr.name,
        "mcp_url": mcp_url(&s, &p.site, &pr.slug),
        "template": sum.template.as_ref().map(|(slug, v, _)| json!({ "slug": slug, "version": v })),
        "tools": tools,
        "secrets": secrets,
    })))
}

async fn patch_tool(
    State(s): State<HostedState>,
    p: Portal,
    Path(params): Path<BTreeMap<String, String>>,
    Json(b): Json<Value>,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let project = params.get("project").cloned().unwrap_or_default();
    let tool = params.get("tool").cloned().unwrap_or_default();
    let pr = p.project(&s, &project).await?;
    let ts = p.store(&s);
    let v = super::operator_api::patch_tool_core(&s, &ts, &pr, &tool, &b, &p.actor()).await?;
    Ok(Json(v))
}

// ---- secrets ---------------------------------------------------------------

async fn list_secrets(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    p.admin()?;
    let ts = p.store(&s);
    // Secret name → projects that use it, and whether it's set.
    let mut uses: BTreeMap<String, (bool, Vec<String>)> = BTreeMap::new();
    for pr in ts.list_projects().await? {
        for (name, set) in summarize(&s, &ts, &pr).await?.secrets {
            let e = uses.entry(name).or_insert((set, Vec::new()));
            e.1.push(pr.slug.clone());
        }
    }
    let secrets: Vec<Value> = ts
        .list_secrets()
        .await?
        .into_iter()
        .map(|x| {
            json!({
                "name": x.name,
                "version": x.version,
                "set_at": x.created_at,
                "restorable_until": x.restorable_until,
                "used_by": uses.get(&x.name).map(|u| u.1.clone()).unwrap_or_default(),
            })
        })
        .collect();
    let missing: Vec<Value> = uses
        .iter()
        .filter(|(_, (set, _))| !set)
        .map(|(n, (_, projects))| json!({ "name": n, "projects": projects }))
        .collect();
    Ok(Json(json!({ "secrets": secrets, "missing": missing })))
}

async fn put_secret(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
    Json(b): Json<super::operator_api::SecretBody>,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let name = param(&params, "name");
    super::operator_api::put_secret_core(&s, p.site.tenant.id, &name, &b.value, &p.actor()).await?;
    Ok(Json(json!({ "name": name })))
}

async fn delete_secret(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    p.write()?;
    p.admin()?;
    super::operator_api::delete_secret_core(
        &s,
        p.site.tenant.id,
        &param(&params, "name"),
        &p.actor(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn secret_versions(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<Json<Value>> {
    p.admin()?;
    let v =
        super::operator_api::secret_versions_core(&s, p.site.tenant.id, &param(&params, "name"))
            .await?;
    Ok(Json(json!(v)))
}

async fn restore_secret(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let name = param(&params, "name");
    let version =
        super::operator_api::restore_secret_core(&s, p.site.tenant.id, &name, &p.actor()).await?;
    Ok(Json(json!({ "name": name, "version": version })))
}

// ---- API keys --------------------------------------------------------------

async fn list_keys(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<Json<Value>> {
    p.admin()?;
    let pr = p.project(&s, &param(&params, "project")).await?;
    Ok(Json(json!(p.store(&s).list_api_keys(pr.id).await?)))
}

async fn create_key(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
    Json(b): Json<super::operator_api::KeyBody>,
) -> PortalResult<(StatusCode, Json<Value>)> {
    p.write()?;
    p.admin()?;
    let pr = p.project(&s, &param(&params, "project")).await?;
    let v = super::operator_api::create_key_core(
        &s,
        p.site.tenant.id,
        &pr,
        &b,
        Some(p.who.member.id),
        &p.actor(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(v)))
}

async fn delete_key(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    p.write()?;
    p.admin()?;
    let id: uuid::Uuid = param(&params, "id")
        .parse()
        .map_err(|_| PortalError::from(StoreError::NotFound("key")))?;
    p.store(&s).delete_api_key_by_id(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- members ---------------------------------------------------------------

fn path_id(params: &RawPathParams, what: &'static str) -> PortalResult<uuid::Uuid> {
    param(params, "id")
        .parse()
        .map_err(|_| StoreError::NotFound(what).into())
}

/// An admin can't remove or demote themselves, so a tenant always keeps
/// the admin who is using it.
fn not_self(p: &Portal, id: uuid::Uuid, what: &str) -> PortalResult<()> {
    if id == p.who.member.id {
        Err(StoreError::Conflict(format!(
            "you can't {what} yourself; ask another administrator"
        ))
        .into())
    } else {
        Ok(())
    }
}

async fn list_members(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    p.admin()?;
    Ok(Json(json!(
        super::people_api::members_json(&s, &p.store(&s)).await?
    )))
}

async fn add_member(
    State(s): State<HostedState>,
    p: Portal,
    Json(b): Json<super::people_api::AddMember>,
) -> PortalResult<(StatusCode, Json<Value>)> {
    p.write()?;
    p.admin()?;
    let v = super::people_api::add_member_core(&s, &p.store(&s), b, &p.actor()).await?;
    Ok((StatusCode::CREATED, Json(v)))
}

async fn update_member(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
    Json(b): Json<super::people_api::UpdateMember>,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let id = path_id(&params, "member")?;
    if b.role.is_some_and(|r| r != forge_core::MemberRole::Admin) {
        not_self(&p, id, "demote")?;
    }
    Ok(Json(
        super::people_api::update_member_core(&s, &p.store(&s), id, b).await?,
    ))
}

async fn remove_member(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    p.write()?;
    p.admin()?;
    let id = path_id(&params, "member")?;
    not_self(&p, id, "remove")?;
    p.store(&s).remove_member(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- connected apps ----------------------------------------------------------

async fn list_grants(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    let only = p.admin().is_err().then_some(p.who.identity.id);
    Ok(Json(json!(
        super::people_api::grants_json(&s, &p.store(&s), only).await?
    )))
}

async fn revoke_grant(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    p.write()?;
    let id = path_id(&params, "connected app")?;
    let ts = p.store(&s);
    if p.admin().is_err() {
        // Members disconnect only their own apps; others' don't exist for them.
        let own = ts
            .list_tenant_grants()
            .await?
            .into_iter()
            .any(|g| g.id == id && g.subject == Some(p.who.identity.id));
        if !own {
            return Err(StoreError::NotFound("connected app").into());
        }
    }
    ts.delete_tenant_grant(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- calls -------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct CallsQuery {
    project: Option<String>,
    limit: Option<u32>,
    tool: Option<String>,
    status: Option<String>,
}

/// Most calls one page returns.
const MAX_CALLS: u32 = 200;

async fn list_calls(
    State(s): State<HostedState>,
    p: Portal,
    axum::extract::Query(q): axum::extract::Query<CallsQuery>,
) -> PortalResult<Json<Value>> {
    let Some(slug) = q.project.filter(|v| !v.is_empty()) else {
        return Err(OpError::BadRequest("name a project: ?project=…".into()).into());
    };
    let pr = p.project(&s, &slug).await?;
    let status = match q.status.as_deref().filter(|v| !v.is_empty()) {
        None => None,
        Some(v) => Some(forge_core::CallStatus::parse(v).ok_or_else(|| {
            OpError::BadRequest(format!(
                "status must be ok, error or unknown_tool (got {v:?})"
            ))
        })?),
    };
    let filter = forge_store::CallFilter {
        tool: q.tool.filter(|v| !v.is_empty()),
        status,
        origin: None,
        since: None,
        before: None,
    };
    let calls = p
        .store(&s)
        .list_calls(pr.id, &filter, q.limit.unwrap_or(50).clamp(1, MAX_CALLS))
        .await?;
    Ok(Json(json!(calls)))
}
