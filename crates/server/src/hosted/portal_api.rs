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
use forge_core::{
    method_allowed, InboundChoice, MemberRole, Project, SecretOwner, TenantId, TokenKind, ToolDef,
    ValidationErrors,
};
use forge_store::{
    valid_display_name, KeyOwner, LinkKind, NewTenantUser, StoreError, TenantStore, TenantUser,
    TenantUserPatch,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::operator_api::OpError;
use super::signin::{signed_in_for, Signed, Site};
use super::templates::doc::{parse_template, tool_overridable};
use super::user_check::{self, valid_email};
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

impl From<ValidationErrors> for PortalError {
    fn from(e: ValidationErrors) -> Self {
        Self::Op(OpError::from(e))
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
        let active = !super::approvals::is_refresh(parts);
        let Some(who) = signed_in_for(s, &site, &parts.headers, active).await else {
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
            .route(&format!("{p}/my-keys"), get(my_keys))
            .route(&format!("{p}/members"), get(list_members).post(add_member))
            .route(&format!("{p}/members/invite-admin"), post(invite_admin))
            .route(
                &format!("{p}/members/{{id}}"),
                patch(update_member).delete(remove_member),
            )
            .route(&format!("{p}/members/{{id}}/reset-link"), post(reset_link))
            .route(&format!("{p}/users"), get(list_users).post(add_user))
            .route(
                &format!("{p}/users/{{id}}"),
                patch(update_user).delete(remove_user),
            )
            .route(
                &format!("{p}/users/{{id}}/sign-in-link"),
                post(sign_in_link),
            )
            .route(&format!("{p}/users/{{id}}/sign-in"), delete(remove_sign_in))
            .route(&format!("{p}/inbound"), get(inbound).patch(set_inbound))
            .route(&format!("{p}/connect"), get(connect))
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

async fn session(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    let admin = p.admin().is_ok();
    let account = p.store(&s).account_for_member(p.who.member.id).await?;
    let is_user = p
        .store(&s)
        .user_for_member(p.who.member.id)
        .await?
        .is_some();
    // Shown once: who reset this admin's password, and when. Not to the
    // session the reset link itself started: the notice is for whoever
    // signs in next.
    let notice = if p.who.from_link {
        None
    } else {
        match p.store(&s).take_notice(p.who.member.id).await {
            Ok(n) => n.map(|(by, at)| json!({ "reset_by": by, "reset_at": at })),
            Err(e) => {
                tracing::error!(error = %e, "reading a reset notice");
                None
            }
        }
    };
    Ok(Json(json!({
        "notice": notice,
        "tenant": { "slug": p.site.tenant.slug, "name": p.site.tenant.name },
        "person": {
            "email": p.who.identity.email,
            "name": p.who.identity.name,
        },
        // For people who sign in with a password: their username.
        "login": account.as_ref().map(|a| &a.login),
        "can_change_password": account.as_ref().is_some_and(|a| a.has_password),
        // The signed-in member: an admin gives keys to themselves by this id.
        "member_id": p.who.member.id,
        "role": p.who.member.role,
        "csrf": p.who.csrf,
        "base": p.site.prefix(),
        "self_service": admin.then(|| super::self_service::offered(&p.site.tenant.policy.capabilities)),
        "pages": if admin {
            json!(["overview", "servers", "connections", "secrets", "members", "users", "keys", "access", "connect", "verify", "apps", "approvals", "calls", "my-keys", "domains", "branding"])
        } else if is_user {
            json!(["overview", "servers", "connections", "apps", "approvals", "my-keys"])
        } else {
            json!(["overview", "servers", "connections", "apps", "approvals", "calls", "my-keys"])
        },
    })))
}

/// What a project needs and offers, worked out once for list and detail.
struct Summary {
    tools: Vec<ToolDef>,
    /// Tool name → it can't work until a secret is set.
    blocked: BTreeSet<String>,
    /// The blocked tools whose secret is the operator's to set.
    waiting_on_provider: BTreeSet<String>,
    /// The tenant's own secrets the project uses: name → set? The
    /// operator's are never named to the tenant.
    secrets: BTreeMap<String, bool>,
    /// From the template: secret descriptions and per-tool overridable fields.
    template: Option<(String, i32, super::templates::doc::TemplateDoc)>,
}

async fn summarize(s: &HostedState, ts: &TenantStore, p: &Project) -> PortalResult<Summary> {
    let tools = ts.list_tools(p.id).await?;
    let owners = ts.secret_owners(p.id).await?;
    let set = ts.set_secrets(Some(p.id), &owners).await?;
    let sealed = |r: &forge_core::SecretRef| (r.scheme() == "sealed").then(|| r.name().to_owned());
    let mut by_auth = BTreeMap::new();
    for a in ts.list_auth_configs(p.id).await? {
        if let Some(n) = sealed(&a.secret_ref) {
            by_auth.insert(a.id, n);
        }
    }
    for c in ts.list_connections(p.id).await? {
        if let Some(n) = sealed(&c.dsn_ref) {
            by_auth.insert(c.id, n);
        }
    }
    let secrets = by_auth
        .values()
        .filter(|n| owners.of(n) == SecretOwner::Tenant)
        .map(|n| (n.clone(), set.contains(n)))
        .collect();
    let mut blocked = BTreeSet::new();
    let mut waiting_on_provider = BTreeSet::new();
    for t in &tools {
        let needs = t.kind.auth_ref().or(t.kind.connection_ref());
        let Some(n) = needs.and_then(|id| by_auth.get(&id)) else {
            continue;
        };
        if !set.contains(n) {
            blocked.insert(t.name.clone());
            if owners.of(n) == SecretOwner::Operator {
                waiting_on_provider.insert(t.name.clone());
            }
        }
    }
    let template = match ts.instance_for_project(p.id).await? {
        None => None,
        // Its first sync hasn't finished: no release to read yet.
        Some(inst) if inst.version == 0 => None,
        Some(inst) => {
            let op = s.store.operator();
            let t = op.get_template(&inst.template_id.to_string()).await?;
            let v = op.get_version(inst.template_id, inst.version).await?;
            let doc = parse_template(v.document.as_deref().unwrap_or_default()).map_err(|e| {
                OpError::Internal(format!("stored template version doesn't parse: {e}"))
            })?;
            // A linked project's template is an internal record: show its name.
            let shown = match ts.managed_source(p.id).await? {
                Some(_) => t.name,
                None => t.slug,
            };
            Some((shown, inst.version, doc))
        }
    };
    Ok(Summary {
        tools,
        blocked,
        waiting_on_provider,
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
                "waiting_on_provider": sum.waiting_on_provider.contains(&t.name),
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

/// The signed-in person's own access keys, to look at: a user's are the
/// ones given to that user, anyone else's the ones given to them as a member.
async fn my_keys(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    let ts = p.store(&s);
    let me = match ts.user_for_member(p.who.member.id).await? {
        Some(u) => KeyOwner::User(u.id),
        None => KeyOwner::Member(p.who.member.id),
    };
    let mut out = Vec::new();
    for pr in ts.list_projects().await? {
        if !p.who.member.can_use(pr.id) {
            continue;
        }
        for k in ts.list_api_keys(pr.id).await? {
            if k.owner == Some(me) {
                out.push(json!({
                    "name": k.name,
                    "project": pr.slug,
                    "prefix": k.prefix,
                    "created_at": k.created_at,
                    "last_used_at": k.last_used_at,
                    "expires_at": k.expires_at,
                }));
            }
        }
    }
    Ok(Json(json!(out)))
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
    let v = super::people_api::add_member_core(&s, &p.site.tenant, b, &p.actor()).await?;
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
    if b.role.is_some_and(|r| r != MemberRole::Admin) {
        keeps_an_admin(&p.store(&s), id).await?;
        not_self(&p, id, "demote")?;
    }
    Ok(Json(
        super::people_api::update_member_core(&s, &p.site.tenant, id, b).await?,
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
    keeps_an_admin(&p.store(&s), id).await?;
    not_self(&p, id, "remove")?;
    super::people_api::not_a_users(&p.store(&s), id).await?;
    p.store(&s).remove_member(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Refuses to remove or demote member `id` when they are the tenant's
/// only administrator.
async fn keeps_an_admin(ts: &TenantStore, id: uuid::Uuid) -> PortalResult<()> {
    let members = ts.list_members().await?;
    let is_admin = |m: &&forge_core::Member| m.role == MemberRole::Admin;
    let target_is_admin = members.iter().filter(is_admin).any(|m| m.id == id);
    if target_is_admin && members.iter().filter(is_admin).count() <= 1 {
        return Err(StoreError::Conflict(
            "the last administrator can't be removed or demoted; invite another administrator first"
                .into(),
        )
        .into());
    }
    Ok(())
}

/// Records a portal change in the admin audit log (never secrets).
async fn record(s: &HostedState, p: &Portal, action: &str, target: &str, details: Value) {
    if let Err(e) = s
        .store
        .operator()
        .record_audit(
            &p.actor(),
            action,
            Some(p.site.tenant.id),
            Some(target),
            &details,
        )
        .await
    {
        tracing::error!(error = %e, action, "could not record an admin audit entry");
    }
}

/// The identity of a password account's member.
async fn local_identity(
    s: &HostedState,
    p: &Portal,
    member_id: uuid::Uuid,
) -> PortalResult<uuid::Uuid> {
    let identity = s
        .store
        .operator()
        .upsert_identity(
            super::signin::LOCAL_ISSUER,
            &format!("{}:{member_id}", p.site.tenant.id.0),
            None,
            None,
        )
        .await?;
    Ok(identity.id)
}

#[derive(Deserialize)]
struct InviteAdmin {
    login: String,
    email: Option<String>,
}

/// Adds an administrator who signs in with a password: a member bound to
/// its own `local` identity, with a password account and a one-time invite
/// link (24 h), shown only now.
async fn invite_admin(
    State(s): State<HostedState>,
    p: Portal,
    Json(b): Json<InviteAdmin>,
) -> PortalResult<(StatusCode, Json<Value>)> {
    p.write()?;
    p.admin()?;
    let login = super::people_api::tenant_login(&b.login, &p.site.tenant.slug)?;
    let login = login.as_str();
    let email = valid_email("email", b.email.as_deref())?;
    let ts = p.store(&s);
    // Checked first so a taken login makes no identity; adding the member
    // checks again under the login lock.
    if ts.login_taken(login).await? {
        return Err(StoreError::Conflict(super::people_api::LOGIN_TAKEN.into()).into());
    }
    let reach = (MemberRole::Admin, &None);
    user_check::require(&s, &p.site.tenant, Some(&email), None, reach).await?;
    let member_id = uuid::Uuid::new_v4();
    let identity = local_identity(&s, &p, member_id).await?;
    ts.add_local_member(
        member_id,
        identity,
        login,
        MemberRole::Admin,
        &p.actor(),
        Some(&email),
    )
    .await?;
    let (secret, expires_at) = ts
        .issue_link(member_id, LinkKind::Invite, &p.actor())
        .await?;
    let url = super::operator_api::link_url(&s, &p.site.tenant, &secret).await?;
    record(
        &s,
        &p,
        "member.admin_invited",
        &member_id.to_string(),
        json!({ "member_id": member_id, "login": login, "expires_at": expires_at }),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "login": login, "url": url, "expires_at": expires_at })),
    ))
}

/// A one-time password reset link (1 h) for another administrator with a
/// password account, shown only now. Never for oneself or a non-admin (422).
async fn reset_link(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let id = path_id(&params, "member")?;
    let ts = p.store(&s);
    let target = ts.get_member(id).await?;
    super::people_api::not_a_users(&ts, id).await?;
    if id == p.who.member.id {
        return Err(ValidationErrors::single(
            "member",
            "you can't issue a reset link for yourself; ask another administrator",
        )
        .into());
    }
    if target.role != MemberRole::Admin {
        return Err(ValidationErrors::single(
            "member",
            "reset links are for administrators; this member isn't one",
        )
        .into());
    }
    let Some(account) = ts.account_for_member(id).await? else {
        return Err(super::operator_api::no_account().into());
    };
    let (secret, expires_at) = match ts.issue_link(id, LinkKind::Reset, &p.actor()).await {
        Err(StoreError::NotFound("account")) => {
            return Err(super::operator_api::no_account().into())
        }
        r => r?,
    };
    record(
        &s,
        &p,
        "member.reset_link_issued",
        &id.to_string(),
        json!({ "member_id": id, "login": account.login, "expires_at": expires_at }),
    )
    .await;
    let url = super::operator_api::link_url(&s, &p.site.tenant, &secret).await?;
    Ok(Json(json!({ "url": url, "expires_at": expires_at })))
}

// ---- users (key holders) -----------------------------------------------------

/// A user as the portal shows them: projects by slug, `null` for all.
pub(crate) fn user_json(all: &[Project], u: &TenantUser) -> Value {
    let projects = u.projects.as_ref().map(|ids| {
        ids.iter()
            .filter_map(|id| all.iter().find(|p| p.id == *id).map(|p| p.slug.clone()))
            .collect::<Vec<_>>()
    });
    json!({
        "id": u.id,
        "login": u.login,
        "display_name": u.display_name,
        "projects": projects,
        "created_at": u.created_at,
        "created_by": u.created_by,
        "email": u.contact_email,
        "sign_in": u.sign_in,
    })
}

async fn list_users(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    p.admin()?;
    let ts = p.store(&s);
    let all = ts.list_projects().await?;
    let users: Vec<Value> = ts
        .list_users()
        .await?
        .iter()
        .map(|u| user_json(&all, u))
        .collect();
    Ok(Json(json!(users)))
}

#[derive(Deserialize)]
struct AddUser {
    login: String,
    email: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    /// Project slugs; absent or `null` for every project.
    #[serde(default)]
    projects: Option<Vec<String>>,
}

async fn add_user(
    State(s): State<HostedState>,
    p: Portal,
    Json(b): Json<AddUser>,
) -> PortalResult<(StatusCode, Json<Value>)> {
    p.write()?;
    p.admin()?;
    let login = super::people_api::tenant_login(&b.login, &p.site.tenant.slug)?;
    let ts = p.store(&s);
    let projects = match &b.projects {
        Some(keys) => Some(super::people_api::project_ids(&ts, keys).await?),
        None => None,
    };
    let email = valid_email("email", b.email.as_deref())?;
    // Before asking; adding them checks again.
    let display_name = valid_display_name(b.display_name.as_deref().unwrap_or_default())?;
    if ts.login_taken(&login).await? {
        return Err(StoreError::Conflict(super::people_api::LOGIN_TAKEN.into()).into());
    }
    let reach = (MemberRole::Member, &projects);
    user_check::require(&s, &p.site.tenant, Some(&email), None, reach).await?;
    let u = ts
        .add_user(
            &NewTenantUser {
                contact_email: Some(email),
                login,
                display_name,
                projects,
            },
            &p.actor(),
        )
        .await?;
    let all = ts.list_projects().await?;
    Ok((StatusCode::CREATED, Json(user_json(&all, &u))))
}

#[derive(Deserialize)]
struct UpdateUser {
    /// Absent: unchanged.
    email: Option<String>,
    display_name: Option<String>,
    /// Absent: unchanged. `null`: every project.
    #[serde(
        default,
        deserialize_with = "super::people_api::serde_with_null::deserialize"
    )]
    projects: Option<Option<Vec<String>>>,
}

async fn update_user(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
    Json(b): Json<UpdateUser>,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let id = path_id(&params, "user")?;
    let ts = p.store(&s);
    let projects = match b.projects {
        None => None,
        Some(None) => Some(None),
        Some(Some(keys)) => Some(Some(super::people_api::project_ids(&ts, &keys).await?)),
    };
    let email = match b.email.as_deref() {
        None => None,
        typed => Some(valid_email("email", typed)?),
    };
    if let Some(name) = &b.display_name {
        valid_display_name(name)?;
    }
    let u = ts.get_user(id).await?;
    // A new address is a new person to the products: all of theirs are asked.
    let same = email.is_none() || email == u.contact_email;
    let before = same.then_some((MemberRole::Member, &u.projects));
    let after = (MemberRole::Member, projects.as_ref().unwrap_or(&u.projects));
    let asked = email.as_deref().or(u.contact_email.as_deref());
    user_check::require(&s, &p.site.tenant, asked, before, after).await?;
    let u = ts
        .update_user(
            id,
            &TenantUserPatch {
                display_name: b.display_name,
                projects,
                contact_email: email,
            },
        )
        .await?;
    let all = ts.list_projects().await?;
    Ok(Json(user_json(&all, &u)))
}

/// Removes a user and, with them, their keys.
async fn remove_user(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    p.write()?;
    p.admin()?;
    let id = path_id(&params, "user")?;
    p.store(&s).remove_user(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A one-time link for a user to set a password with (24 h), or to reset
/// the one they have (1 h). The first one gives the user a sign-in.
async fn sign_in_link(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<(StatusCode, Json<Value>)> {
    p.write()?;
    p.admin()?;
    let id = path_id(&params, "user")?;
    let ts = p.store(&s);
    let user = ts.get_user(id).await?;
    let member_id = match user.member_id {
        Some(m) => m,
        None => {
            let new = uuid::Uuid::new_v4();
            let identity = local_identity(&s, &p, new).await?;
            // Someone else may have just done this: then it is their member.
            ts.attach_sign_in(id, new, identity, &p.actor()).await?
        }
    };
    let Some(account) = ts.account_for_member(member_id).await? else {
        return Err(StoreError::NotFound("user").into());
    };
    let kind = if account.has_password {
        LinkKind::Reset
    } else {
        LinkKind::Invite
    };
    let (secret, expires_at) = ts.issue_link(member_id, kind, &p.actor()).await?;
    record(
        &s,
        &p,
        "user.sign_in_link_issued",
        &id.to_string(),
        json!({ "login": account.login, "kind": kind.as_str(), "expires_at": expires_at }),
    )
    .await;
    let url = super::operator_api::link_url(&s, &p.site.tenant, &secret).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "login": account.login,
            "kind": kind.as_str(),
            "url": url,
            "expires_at": expires_at,
        })),
    ))
}

/// Takes a user's sign-in away. The user and their keys stay.
async fn remove_sign_in(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    p.write()?;
    p.admin()?;
    let id = path_id(&params, "user")?;
    let ts = p.store(&s);
    let user = ts.get_user(id).await?;
    ts.detach_sign_in(id).await?;
    if user.member_id.is_some() {
        record(
            &s,
            &p,
            "user.sign_in_removed",
            &id.to_string(),
            json!({ "login": user.login }),
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- inbound methods and connection guidance ---------------------------------

/// The methods, by name, in the order the API lists them.
const METHODS: [(TokenKind, &str); 3] = [
    (TokenKind::OAuth, "oauth"),
    (TokenKind::ExternalJwt, "external_jwt"),
    (TokenKind::ApiKey, "api_key"),
];

/// The operator's ceiling (with its key lifetime cap), the tenant's choice,
/// and whether the deployment has an external authorization server at all.
fn inbound_json(s: &HostedState, p: &Portal, choice: &InboundChoice) -> Value {
    json!({
        "ceiling": p.site.tenant.policy.inbound,
        "choice": choice,
        "external_jwt_available": s.external_as.is_some(),
    })
}

async fn inbound(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    p.admin()?;
    let choice = p.store(&s).inbound_choice().await?;
    Ok(Json(inbound_json(&s, &p, &choice)))
}

/// A full or partial choice; fields left out keep their values.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChoicePatch {
    oauth: Option<bool>,
    external_jwt: Option<bool>,
    api_key: Option<bool>,
}

async fn set_inbound(
    State(s): State<HostedState>,
    p: Portal,
    Json(b): Json<ChoicePatch>,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let ceiling = p.site.tenant.policy.inbound;
    let mut errs = ValidationErrors::default();
    for (name, wanted, allowed) in [
        ("oauth", b.oauth, ceiling.oauth),
        ("external_jwt", b.external_jwt, ceiling.external_jwt),
        ("api_key", b.api_key, ceiling.api_key),
    ] {
        if wanted == Some(true) && !allowed {
            errs.push(
                name,
                "the operator doesn't allow this method for this workspace",
            );
        }
    }
    errs.into_result()?;
    let ts = p.store(&s);
    let before = ts.inbound_choice().await?;
    let after = InboundChoice {
        oauth: b.oauth.unwrap_or(before.oauth),
        external_jwt: b.external_jwt.unwrap_or(before.external_jwt),
        api_key: b.api_key.unwrap_or(before.api_key),
    };
    if after != before {
        ts.set_inbound_choice(&after).await?;
        record(
            &s,
            &p,
            "tenant.inbound_changed",
            &p.site.tenant.slug,
            json!({ "before": before, "after": after }),
        )
        .await;
    }
    Ok(Json(inbound_json(&s, &p, &after)))
}

/// Per project: its MCP endpoint and the methods that work there now
/// (allowed by both the ceiling and the choice; `external_jwt` only when
/// the deployment has an external authorization server). No secrets.
async fn connect(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    p.admin()?;
    let ts = p.store(&s);
    let ceiling = p.site.tenant.policy.inbound;
    let choice = ts.inbound_choice().await?;
    let methods: Vec<&str> = METHODS
        .iter()
        .filter(|(k, _)| method_allowed(&ceiling, &choice, *k))
        .filter(|(k, _)| *k != TokenKind::ExternalJwt || s.external_as.is_some())
        .map(|(_, name)| *name)
        .collect();
    let out: Vec<Value> = ts
        .list_projects()
        .await?
        .iter()
        .map(|pr| {
            json!({
                "project": pr.slug,
                "name": pr.name,
                "endpoint": mcp_url(&s, &p.site, &pr.slug),
                "methods": methods,
            })
        })
        .collect();
    Ok(Json(json!(out)))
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
    // It shows everyone's calls with their arguments, so not for users.
    if p.store(&s)
        .user_for_member(p.who.member.id)
        .await?
        .is_some()
    {
        return Err(PortalError::Forbidden);
    }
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
