//! `/operator/v1` serves the dashboard and bearer API clients. Both use
//! the same per-route scope checks.

use std::collections::BTreeSet;

use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header::AUTHORIZATION, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use forge_core::{CallStatus, Tenant, TenantId, TenantPolicy, TenantStatus, ValidationErrors};
use forge_hosted::ownership::{check_secret_value, SecretChoice};
use forge_hosted::policy::secret_names;
use forge_hosted::rotation::{rotate_data_key, RotateError};
use forge_store::{
    is_valid_secret_name, ApiKeyInput, CallFilter, KeyOwner, LinkKind, NewTenant, SecretOwners,
    StoreError, TenantPatch, TenantStore, OPERATOR_SCOPES,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::project_secrets::{audit_choice, need_values, ShareBody};
use super::{error, operator_auth, HostedState};
use crate::faults::run_to_end;
use crate::workspace::OperatorId;

const OPENAPI: &str = include_str!("openapi.json");

pub fn router() -> Router<HostedState> {
    Router::new()
        .route("/openapi.json", get(openapi))
        .route("/whoami", get(whoami))
        .route("/tenants", post(create_tenant).get(list_tenants))
        .route(
            "/tenants/{tenant}",
            get(get_tenant).patch(patch_tenant).delete(delete_tenant),
        )
        .route("/tenants/{tenant}/suspend", post(suspend))
        .route("/tenants/{tenant}/resume", post(resume))
        .route("/tenants/{tenant}/rotate-key", post(rotate_key))
        .route("/tenants/{tenant}/secrets", get(list_secrets))
        .route(
            "/tenants/{tenant}/secrets/{name}/versions",
            get(secret_versions),
        )
        .route(
            "/tenants/{tenant}/secrets/{name}/restore",
            post(restore_secret),
        )
        .route(
            "/tenants/{tenant}/secrets/{name}",
            put(put_secret).delete(delete_secret),
        )
        .route(
            "/tenants/{tenant}/projects",
            post(import_project).get(list_projects),
        )
        .route(
            "/tenants/{tenant}/projects/{project}/tools/{tool}",
            patch(patch_tool),
        )
        .route(
            "/tenants/{tenant}/projects/{project}/keys",
            post(create_key).get(list_keys),
        )
        .route(
            "/tenants/{tenant}/projects/{project}/keys/{id}/renew",
            post(renew_key),
        )
        .route("/tenants/{tenant}/keys/{id}", delete(delete_key))
        .route("/tenants/{tenant}/users", get(list_users))
        .route(
            "/tenants/{tenant}/members/{id}/reset-link",
            post(reset_link),
        )
        .route("/tenants/{tenant}/mcp-endpoints", get(mcp_endpoints))
        .route("/tenants/{tenant}/calls", get(list_calls))
        .merge(super::tokens_api::router())
        .merge(super::approvals::operator_router())
        .merge(super::templates::api::router())
        .merge(super::my_projects::router())
        .merge(super::managed_projects::router())
        .merge(super::user_check::router())
        .merge(super::people_api::router())
        .merge(super::usage_api::router())
        .merge(super::webhooks::router())
        .merge(super::identity::operator_router())
        .merge(super::domains::operator_router())
        .merge(super::branding::operator_router())
        .merge(super::brand_api::operator_router())
        .merge(super::project_secrets::router())
}

/// An operator API failure, in the API's error shape.
pub enum OpError {
    Unauthorized,
    SignIn,
    CrossOrigin,
    Forbidden(&'static str),
    /// The source project owns this part of a linked project.
    Linked,
    /// The tenant is suspended or being deleted.
    Inactive,
    BadRequest(String),
    /// The bundle breaks the tenant's policy.
    Policy(Vec<forge_hosted::policy::PolicyError>),
    Store(StoreError),
    /// The products behind these projects didn't say whether a person exists.
    NoAnswer(String),
    Internal(String),
}

impl OpError {
    /// What an update report records about the failure (no internals).
    pub(crate) fn describe(&self) -> Value {
        match self {
            Self::Policy(errs) => json!({
                "error": "this version isn't allowed by the workspace's policy",
                "fields": errs,
            }),
            Self::Store(StoreError::Validation(v)) => {
                json!({ "error": v.to_string(), "fields": v.errors })
            }
            Self::Store(StoreError::Conflict(m)) | Self::BadRequest(m) => json!({ "error": m }),
            Self::Store(StoreError::NotFound(what)) => {
                json!({ "error": format!("{what} not found") })
            }
            Self::Store(e @ StoreError::Overrides(lost)) => {
                json!({ "error": e.to_string(), "overrides": overrides_json(lost) })
            }
            Self::Inactive => json!({ "error": INACTIVE }),
            _ => json!({ "error": crate::faults::internal_message() }),
        }
    }
}

fn overrides_json(lost: &[(String, String)]) -> Value {
    lost.iter()
        .map(|(key, field)| json!({ "tool_key": key, "field": field }))
        .collect()
}

const INACTIVE: &str =
    "this workspace is suspended or being deleted; its projects can't be changed";

const LINKED: &str = "this project is linked to a shared project; change it in the source project and publish, or override what the tool allows";

/// The failure as plain text, internals included (for the upgrade's log,
/// which only the self-hosted admin sees).
pub(crate) fn op_error_text(e: &OpError) -> String {
    match e {
        OpError::Unauthorized => "unauthorized".into(),
        OpError::SignIn => "sign in required".into(),
        OpError::CrossOrigin => "invalid dashboard request".into(),
        OpError::Forbidden(m) => (*m).into(),
        OpError::Linked => LINKED.into(),
        OpError::Inactive => INACTIVE.into(),
        OpError::BadRequest(m) | OpError::Internal(m) => m.clone(),
        OpError::Policy(errs) => format!("{} policy error(s)", errs.len()),
        OpError::NoAnswer(who) => format!("no answer about a person from {who}"),
        OpError::Store(e) => e.to_string(),
    }
}

impl From<StoreError> for OpError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

impl From<RotateError> for OpError {
    fn from(e: RotateError) -> Self {
        match e {
            RotateError::Store(e) => Self::Store(e),
            RotateError::Key(m) => Self::Internal(m),
        }
    }
}

impl From<ValidationErrors> for OpError {
    fn from(e: ValidationErrors) -> Self {
        Self::Store(StoreError::Validation(e))
    }
}

impl IntoResponse for OpError {
    fn into_response(self) -> Response {
        match self {
            Self::SignIn => error(
                StatusCode::UNAUTHORIZED,
                "sign_in_required",
                "Sign in to continue.",
            ),
            Self::CrossOrigin => error(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Invalid dashboard request.",
            ),
            Self::Unauthorized => error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "send an operator token as `Authorization: Bearer …`",
            ),
            Self::Forbidden(scope) => error(
                StatusCode::FORBIDDEN,
                "forbidden",
                format!("missing the `{scope}` scope"),
            ),
            Self::Inactive => error(StatusCode::FORBIDDEN, "tenant_not_active", INACTIVE),
            Self::Linked => error(StatusCode::FORBIDDEN, "linked_project", LINKED),
            Self::NoAnswer(who) => error(
                StatusCode::BAD_GATEWAY,
                "user_check_failed",
                format!("{who} couldn't be asked. Try again."),
            ),
            Self::BadRequest(m) => error(StatusCode::BAD_REQUEST, "bad_request", m),
            Self::Policy(errs) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "error": {
                    "code": "policy",
                    "message": "the bundle isn't allowed for this workspace",
                    "type": "/errors/policy",
                    "fields": errs,
                } })),
            )
                .into_response(),
            Self::Store(StoreError::NotFound(what)) => error(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("{what} not found"),
            ),
            Self::Store(StoreError::Conflict(m)) => error(StatusCode::CONFLICT, "conflict", m),
            Self::Store(ref e @ StoreError::Overrides(ref lost)) => (
                StatusCode::CONFLICT,
                Json(json!({ "error": {
                    "code": "override_conflict",
                    "message": e.to_string(),
                    "type": "/errors/override_conflict",
                    "overrides": overrides_json(lost),
                } })),
            )
                .into_response(),
            Self::Store(StoreError::Validation(errs)) => {
                let mut r = error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "validation",
                    errs.to_string(),
                );
                *r.body_mut() = axum::body::Body::from(
                    json!({ "error": {
                        "code": "validation",
                        "message": errs.to_string(),
                        "type": "/errors/validation",
                        "fields": errs.errors,
                    } })
                    .to_string(),
                );
                r
            }
            Self::Store(e) => {
                tracing::error!(error = %e, "operator API");
                internal()
            }
            Self::Internal(m) => {
                tracing::error!(error = %m, "operator API");
                internal()
            }
        }
    }
}

fn internal() -> Response {
    super::internal_error()
}

pub(crate) type OpResult<T> = Result<T, OpError>;

/// Who is calling: bootstrap (every scope), a scoped token or an account.
pub struct Operator {
    pub name: String,
    pub id: OperatorId,
    scopes: Option<Vec<String>>,
}

impl Operator {
    /// The scopes this caller holds (every scope for the bootstrap token).
    pub(crate) fn scope_list(&self) -> Vec<String> {
        match &self.scopes {
            None => OPERATOR_SCOPES.iter().map(|s| (*s).to_owned()).collect(),
            Some(s) => s.clone(),
        }
    }

    pub(crate) fn need(&self, scope: &'static str) -> OpResult<()> {
        match &self.scopes {
            None => Ok(()),
            Some(s) if s.iter().any(|x| x == scope) => Ok(()),
            Some(_) => Err(OpError::Forbidden(scope)),
        }
    }

    pub(crate) fn creator(&self) -> String {
        match self.id {
            OperatorId::Token(_) => format!("operator:{}", self.name),
            OperatorId::Account(_) => format!("operator-account:{}", self.name),
        }
    }

    pub(super) fn account(a: forge_store::OperatorAccount) -> Self {
        Self {
            name: a.username,
            id: OperatorId::Account(a.id),
            scopes: Some(a.scopes),
        }
    }

    pub(super) fn identity(&self, s: &HostedState) -> Json<Value> {
        let mut value = json!(self.id);
        value["name"] = json!(self.name);
        value["scopes"] = json!(self.scope_list());
        value["home_tenant"] = json!(s.cfg.default_tenant);
        Json(value)
    }

    pub(super) async fn bearer(headers: &HeaderMap, state: &HostedState) -> OpResult<Self> {
        let token = headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .ok_or(OpError::Unauthorized)?;
        let op = 'found: {
            if let Some(boot) = &state.cfg.bootstrap_token {
                if same_secret(boot.as_bytes(), token.as_bytes()) {
                    break 'found Self {
                        name: "bootstrap".into(),
                        id: OperatorId::Token(Uuid::nil()),
                        scopes: None,
                    };
                }
            }
            match state.store.operator().find_operator_token(token).await? {
                Some(t) => Self {
                    name: t.name,
                    id: OperatorId::Token(t.id),
                    scopes: Some(t.scopes),
                },
                None => return Err(OpError::Unauthorized),
            }
        };
        Ok(op)
    }
}

impl FromRequestParts<HostedState> for Operator {
    type Rejection = OpError;

    async fn from_request_parts(parts: &mut Parts, state: &HostedState) -> OpResult<Self> {
        let op = {
            let active = !super::approvals::is_refresh(parts);
            operator_auth::authenticate(state, &parts.headers, active).await?
        };
        if matches!(op.id, OperatorId::Account(_))
            && !matches!(parts.method, Method::GET | Method::HEAD)
        {
            operator_auth::require_mutation_headers(&parts.headers)?;
        }
        if let Some(actor) = parts.extensions.get::<super::people_api::AuditActor>() {
            if let Ok(mut a) = actor.0.lock() {
                *a = Some((op.creator(), op.id));
            }
        }
        Ok(op)
    }
}

/// Compares without stopping at the first difference.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `{tenant}` is a slug or an id.
pub(crate) async fn tenant(state: &HostedState, key: &str) -> OpResult<Tenant> {
    let op = state.store.operator();
    Ok(match key.parse::<Uuid>() {
        Ok(id) => op.get_tenant(TenantId(id)).await?,
        Err(_) => op.tenant_by_slug(key).await?,
    })
}

/// The caller's name, id and scopes.
async fn whoami(op: Operator, State(s): State<HostedState>) -> Json<Value> {
    op.identity(&s)
}

/// `origin` (on the base domain or under it) with the port the caller
/// reached this install on. The port isn't a setting: only the caller's
/// Host header has it.
fn with_port(cfg: &super::HostedConfig, headers: &HeaderMap, origin: String) -> String {
    let port = headers
        .get(axum::http::header::HOST)
        .and_then(|h| h.to_str().ok()?.rsplit_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case(&cfg.base_domain))
        .and_then(|(_, port)| port.parse::<u16>().ok());
    let Some(port) = port else { return origin };
    let end = origin.find("://").map_or(0, |i| i + 3);
    let end = origin[end..].find('/').map_or(origin.len(), |i| end + i);
    let host = &origin[..end];
    if !host.ends_with(&cfg.base_domain) {
        return origin;
    }
    format!("{host}:{port}{}", &origin[end..])
}

/// The API's description, with this install's address and name filled in.
async fn openapi(
    _op: Operator,
    State(s): State<HostedState>,
    headers: HeaderMap,
) -> OpResult<Json<Value>> {
    let mut doc: Value =
        serde_json::from_str(OPENAPI).map_err(|e| OpError::Internal(e.to_string()))?;
    doc["servers"] = json!([{
        "url": with_port(&s.cfg, &headers, format!("{}://{}", s.cfg.public_scheme, s.cfg.base_domain))
    }]);
    let brand = s.brand.get(&s).await;
    doc["info"]["title"] = json!(format!("{} operator API", brand.name()));
    Ok(Json(doc))
}

#[derive(Deserialize)]
struct CreateTenant {
    slug: String,
    name: String,
    #[serde(default)]
    external_ref: Option<String>,
    #[serde(default)]
    policy: Option<TenantPolicy>,
    /// The first admin's login, saved with `-{slug}` at the end; they get
    /// a one-time invite link.
    #[serde(default)]
    admin_login: Option<String>,
    /// The first admin's email; required with `admin_login`.
    #[serde(default)]
    admin_email: Option<String>,
}

async fn create_tenant(
    op: Operator,
    State(s): State<HostedState>,
    Json(b): Json<CreateTenant>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("tenants:write")?;
    let mut errs = forge_core::validate_new_tenant_slug(&b.slug)
        .err()
        .unwrap_or_default();
    let admin_login = match b.admin_login.as_deref() {
        Some(typed) => match super::people_api::tenant_login(typed, &b.slug) {
            Ok(login) => Some(login),
            Err(bad) => {
                for e in bad.errors {
                    errs.push("admin_login", e.message);
                }
                None
            }
        },
        None => None,
    };
    let mut admin_email = None;
    if b.admin_login.is_some() {
        match super::user_check::valid_email("admin_email", b.admin_email.as_deref()) {
            Ok(e) => admin_email = Some(e),
            Err(bad) => errs.errors.extend(bad.errors),
        }
    } else if b.admin_email.is_some() {
        errs.push("admin_login", "give the first admin's username too");
    }
    errs.into_result()?;
    let new = NewTenant {
        slug: b.slug,
        name: b.name,
        external_ref: b.external_ref,
        policy: b.policy.unwrap_or_default(),
        inbound_choice: forge_core::InboundChoice::default(),
    };
    let op_store = s.store.operator();
    let Some(login) = admin_login.as_deref() else {
        let t = new_tenant(&s.deks, &op_store, &new).await?;
        tracing::info!(tenant = %t.slug, by = %op.name, "tenant created");
        return Ok((StatusCode::CREATED, Json(json!(t))));
    };
    // The tenant and its first admin are made together or not at all: the
    // admin is a member bound to its own `local` identity (no email or
    // subject another sign-in could claim), with a password account and a
    // one-time invite link.
    let (wrapped, kek) = s.deks.new_wrapped_key().await.map_err(OpError::Internal)?;
    let (t, member_id, (secret, expires_at)) = op_store
        .create_tenant_with_admin(
            &new,
            &wrapped,
            &kek,
            login,
            admin_email.as_deref(),
            super::signin::LOCAL_ISSUER,
            &op.creator(),
        )
        .await?;
    tracing::info!(tenant = %t.slug, by = %op.name, "tenant created with its first admin");
    let url = link_url(&s, &t, &secret).await?;
    audit(
        &s,
        &op,
        "tenant.admin_invited",
        t.id,
        &member_id.to_string(),
        json!({ "member_id": member_id, "login": login, "expires_at": expires_at }),
    )
    .await;
    let mut out = json!(t);
    out["invite"] = json!({ "login": login, "url": url, "expires_at": expires_at });
    Ok((StatusCode::CREATED, Json(out)))
}

/// Creates a tenant with a fresh data key, without an admin.
pub(crate) async fn new_tenant(
    deks: &forge_hosted::dek::DekCache,
    store: &forge_store::OperatorStore,
    new: &NewTenant,
) -> OpResult<Tenant> {
    let (wrapped, kek) = deks.new_wrapped_key().await.map_err(OpError::Internal)?;
    Ok(store.create_tenant(new, &wrapped, &kek).await?)
}

/// `{site}/auth/link?token=…` for a credential link.
pub(crate) async fn link_url(s: &HostedState, t: &Tenant, secret: &str) -> OpResult<String> {
    let mut url = url::Url::parse(&format!("{}/auth/link", super::link_origin(s, t).await))
        .map_err(|e| OpError::Internal(e.to_string()))?;
    url.query_pairs_mut().append_pair("token", secret);
    Ok(url.into())
}

/// Records an operator change in the admin audit log (never secrets).
pub(super) async fn audit(
    s: &HostedState,
    op: &Operator,
    action: &str,
    t: TenantId,
    target: &str,
    mut details: Value,
) {
    if let (Some(o), Value::Object(id)) = (details.as_object_mut(), json!(op.id)) {
        o.extend(id);
    }
    if let Err(e) = s
        .store
        .operator()
        .record_audit(&op.creator(), action, Some(t), Some(target), &details)
        .await
    {
        tracing::error!(error = %e, action, "could not record an admin audit entry");
    }
}

pub(crate) fn no_account() -> OpError {
    ValidationErrors::single("member", "signs in elsewhere and has no password to reset").into()
}

/// Reset links an operator may issue per tenant per hour.
pub(crate) const RESETS_PER_HOUR: u32 = 10;

/// A one-time password reset link (1 h) for a member with a password
/// account, for support after they verified the person.
async fn reset_link(
    op: Operator,
    State(s): State<HostedState>,
    Path((key, id)): Path<(String, Uuid)>,
) -> OpResult<Response> {
    op.need("credentials:write")?;
    let t = tenant(&s, &key).await?;
    let ts = s.store.tenant(t.id);
    ts.get_member(id).await?;
    super::people_api::not_a_users(&ts, id).await?;
    let Some(account) = ts.account_for_member(id).await? else {
        return Err(no_account());
    };
    if let Err(wait) = s.reset_links.take(t.id) {
        let mut r = super::error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!(
                "at most {RESETS_PER_HOUR} reset links per tenant per hour; retry in {} s",
                super::limits::retry_secs(wait)
            ),
        );
        if let Ok(v) = super::limits::retry_secs(wait).to_string().parse() {
            r.headers_mut().insert(axum::http::header::RETRY_AFTER, v);
        }
        return Ok(r);
    }
    let (secret, expires_at) = match ts.issue_link(id, LinkKind::Reset, &op.creator()).await {
        Err(StoreError::NotFound("account")) => return Err(no_account()),
        r => r?,
    };
    audit(
        &s,
        &op,
        "member.reset_link_issued",
        t.id,
        &id.to_string(),
        json!({ "member_id": id, "login": account.login, "expires_at": expires_at }),
    )
    .await;
    tracing::info!(tenant = %t.slug, member = %id, by = %op.name, "reset link issued");
    Ok(
        Json(json!({ "url": link_url(&s, &t, &secret).await?, "expires_at": expires_at }))
            .into_response(),
    )
}

#[derive(Deserialize)]
struct ListQuery {
    after: Option<String>,
    limit: Option<u32>,
}

async fn list_tenants(
    op: Operator,
    State(s): State<HostedState>,
    Query(q): Query<ListQuery>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    let (items, next) = s
        .store
        .operator()
        .list_tenants(q.after.as_deref().filter(|a| !a.is_empty()), limit)
        .await?;
    Ok(Json(json!({ "items": items, "next": next })))
}

async fn get_tenant(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    Ok(Json(json!(tenant(&s, &t).await?)))
}

/// Recursive JSON merge patch (RFC 7386).
fn merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(t), Value::Object(p)) => {
            for (k, v) in p {
                if v.is_null() {
                    t.remove(k);
                } else {
                    merge(t.entry(k.clone()).or_insert(Value::Null), v);
                }
            }
        }
        (t, p) => *t = p.clone(),
    }
}

async fn patch_tenant(
    op: Operator,
    State(s): State<HostedState>,
    Path(key): Path<String>,
    Json(b): Json<Value>,
) -> OpResult<Json<Tenant>> {
    op.need("tenants:write")?;
    let t = tenant(&s, &key).await?;
    let obj = b
        .as_object()
        .ok_or_else(|| OpError::BadRequest("the body must be a JSON object".into()))?;
    // The slug is in the tenant's address and its users' logins.
    if obj.get("slug").is_some_and(|v| *v != json!(t.slug)) {
        return Err(ValidationErrors::single(
            "slug",
            "can't be changed after the tenant is created",
        )
        .into());
    }
    let mut patch = TenantPatch::default();
    if let Some(n) = obj.get("name") {
        patch.name = Some(
            n.as_str()
                .ok_or_else(|| OpError::BadRequest("name must be a string".into()))?
                .to_owned(),
        );
    }
    if let Some(r) = obj.get("external_ref") {
        patch.external_ref = Some(match r {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => {
                return Err(OpError::BadRequest(
                    "external_ref must be a string or null".into(),
                ))
            }
        });
    }
    if let Some(p) = obj.get("policy") {
        // Fields left out keep their current values.
        let mut current =
            serde_json::to_value(&t.policy).map_err(|e| OpError::Internal(e.to_string()))?;
        merge(&mut current, p);
        let policy: TenantPolicy = serde_json::from_value(current)
            .map_err(|e| OpError::from(ValidationErrors::single("policy", e.to_string())))?;
        patch.policy = Some(policy);
    }
    let before = t.policy.clone();
    let changes_access = patch.policy.is_some();
    let t = s.store.operator().update_tenant(t.id, &patch).await?;
    if changes_access && before != t.policy {
        audit(
            &s,
            &op,
            "tenant.changed",
            t.id,
            &t.slug,
            json!({
                "before": { "policy": before },
                "after": { "policy": t.policy },
            }),
        )
        .await;
    }
    Ok(Json(t))
}

async fn set_status(s: &HostedState, key: &str, status: TenantStatus) -> OpResult<Tenant> {
    let t = tenant(s, key).await?;
    let t = s.store.operator().set_status(t.id, status).await?;
    if status == TenantStatus::Active {
        super::managed_projects::catch_up_tenant(s, t.id).await;
    } else {
        s.mcp.close_tenant(t.id);
    }
    let event = match status {
        TenantStatus::Suspended => Some("tenant.suspended"),
        TenantStatus::Active => Some("tenant.resumed"),
        _ => None,
    };
    if let Some(event) = event {
        let key = format!("{event}:{}:{}", t.id.0, t.updated_at.timestamp_millis());
        let data = json!({ "tenant_id": t.id, "tenant": t.slug, "status": t.status });
        // The change stands even if the event can't be queued.
        if let Err(e) = super::webhooks::enqueue(s, event, data, &key).await {
            tracing::error!(error = %e, event, "could not queue a webhook event");
        }
    }
    Ok(t)
}

async fn suspend(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Tenant>> {
    op.need("tenants:write")?;
    let t = set_status(&s, &t, TenantStatus::Suspended).await?;
    tracing::info!(tenant = %t.slug, by = %op.name, "tenant suspended");
    Ok(Json(t))
}

async fn resume(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Tenant>> {
    op.need("tenants:write")?;
    let t = set_status(&s, &t, TenantStatus::Active).await?;
    tracing::info!(tenant = %t.slug, by = %op.name, "tenant resumed");
    Ok(Json(t))
}

async fn rotate_key(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("tenants:write")?;
    let t = tenant(&s, &t).await?;
    let n = rotate_data_key(&s.store.operator(), &s.deks, t.id).await?;
    tracing::info!(tenant = %t.slug, by = %op.name, secrets = n, "workspace key rotated");
    Ok(Json(json!({ "tenant": t.slug, "secrets": n })))
}

async fn delete_tenant(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<(StatusCode, Json<Tenant>)> {
    op.need("tenants:write")?;
    let found = tenant(&s, &t).await?;
    if found.external_ref.as_deref() == Some(forge_store::HOME_REF)
        || s.cfg.default_tenant.as_deref() == Some(found.slug.as_str())
    {
        return Err(StoreError::Conflict(
            "My projects belongs to this install and can't be deleted".into(),
        )
        .into());
    }
    let t = set_status(&s, &t, TenantStatus::Deleting).await?;
    tracing::info!(tenant = %t.slug, by = %op.name, "tenant marked for deletion");
    Ok((StatusCode::ACCEPTED, Json(t)))
}

pub(crate) struct SecretBody {
    pub(crate) value: String,
}

// Read by hand: serde's own type errors quote what was sent, which may be the
// secret, and a rejected request answers with that text.
impl<'de> Deserialize<'de> for SecretBody {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            value: String,
        }
        // Any input is a `Value`, so no error is made from it here.
        let fields: Fields = serde_json::from_value(Value::deserialize(d)?)
            .map_err(|_| serde::de::Error::custom("send an object with a text `value`"))?;
        Ok(Self {
            value: fields.value,
        })
    }
}

async fn put_secret(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, name)): Path<(String, String)>,
    Json(b): Json<SecretBody>,
) -> OpResult<Json<Value>> {
    op.need("secrets:write")?;
    let t = tenant(&s, &t).await?;
    let version = put_secret_core(&s, t.id, &name, &b.value, &op.creator()).await?;
    Ok(Json(json!({ "name": name, "version": version })))
}

/// Sets a tenant secret (operator API and portal); the value is never
/// returned or logged.
pub(crate) async fn put_secret_core(
    s: &HostedState,
    tenant: TenantId,
    name: &str,
    value: &str,
    by: &str,
) -> OpResult<i32> {
    let mut errs = ValidationErrors::default();
    if !is_valid_secret_name(name) {
        errs.push(
            "name",
            "must be 1–64 characters of letters, digits, `_`, `.` or `-`",
        );
    }
    if let Err(why) = check_secret_value(value) {
        errs.push("value", why);
    }
    errs.into_result()?;
    let version = s
        .secrets
        .put(tenant, name, value, Some(by))
        .await
        .map_err(OpError::Internal)?;
    super::managed_projects::recheck_secrets(s, tenant).await;
    // Tools using it must pick up the new value.
    for p in s.store.tenant(tenant).list_projects().await? {
        s.changes.notify(p.id);
    }
    tracing::info!(secret = %name, version, by = %by, "secret set");
    Ok(version)
}

async fn secret_versions(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, name)): Path<(String, String)>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let t = tenant(&s, &t).await?;
    Ok(Json(json!(secret_versions_core(&s, t.id, &name).await?)))
}

/// The versions of a tenant secret (never values); 404 if it isn't set.
pub(crate) async fn secret_versions_core(
    s: &HostedState,
    tenant: TenantId,
    name: &str,
) -> OpResult<Vec<forge_store::SecretVersion>> {
    let v = s.store.tenant(tenant).secret_versions(name).await?;
    if v.is_empty() {
        return Err(OpError::Store(StoreError::NotFound("secret")));
    }
    Ok(v)
}

async fn restore_secret(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, name)): Path<(String, String)>,
) -> OpResult<Json<Value>> {
    op.need("secrets:write")?;
    let t = tenant(&s, &t).await?;
    let version = restore_secret_core(&s, t.id, &name, &op.creator()).await?;
    Ok(Json(json!({ "name": name, "version": version })))
}

/// Makes the previous version of a secret active again (operator API and
/// portal); 409 when none can be restored.
pub(crate) async fn restore_secret_core(
    s: &HostedState,
    tenant: TenantId,
    name: &str,
    by: &str,
) -> OpResult<i32> {
    let versions = secret_versions_core(s, tenant, name).await?;
    check_restorable(name, &versions)?;
    let version = s
        .secrets
        .restore_previous(tenant, name, Some(by))
        .await
        .map_err(OpError::Internal)?
        .ok_or_else(|| {
            OpError::Store(StoreError::Conflict(format!(
                "secret {name} has no previous version to restore"
            )))
        })?;
    super::managed_projects::recheck_secrets(s, tenant).await;
    for p in s.store.tenant(tenant).list_projects().await? {
        s.changes.notify(p.id);
    }
    tracing::info!(secret = %name, version, by = %by, "secret restored to its previous value");
    Ok(version)
}

/// 409 unless a previous version of the secret is still kept.
pub(crate) fn check_restorable(
    name: &str,
    versions: &[forge_store::SecretVersion],
) -> OpResult<()> {
    let restorable = versions
        .iter()
        .any(|v| v.restorable_until.is_some_and(|u| u > Utc::now()));
    if !restorable {
        return Err(OpError::Store(StoreError::Conflict(format!(
            "secret {name} has no previous version to restore (they are kept for {} days)",
            forge_store::SECRET_RESTORE_DAYS
        ))));
    }
    Ok(())
}

async fn delete_secret(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, name)): Path<(String, String)>,
) -> OpResult<StatusCode> {
    op.need("secrets:write")?;
    let t = tenant(&s, &t).await?;
    delete_secret_core(&s, t.id, &name, &op.creator()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Removes a tenant secret (operator API and portal).
pub(crate) async fn delete_secret_core(
    s: &HostedState,
    tenant: TenantId,
    name: &str,
    by: &str,
) -> OpResult<()> {
    let ts = s.store.tenant(tenant);
    if !ts.delete_secret(name).await? {
        return Err(StoreError::NotFound("secret").into());
    }
    super::managed_projects::recheck_secrets(s, tenant).await;
    for p in ts.list_projects().await? {
        s.changes.notify(p.id);
    }
    tracing::info!(secret = %name, by = %by, "secret removed");
    Ok(())
}

async fn list_projects(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let t = tenant(&s, &t).await?;
    let ts = s.store.tenant(t.id);
    let mut linked = super::managed_projects::linked(&s, t.id).await?;
    let mut out = Vec::new();
    for p in ts.list_projects().await? {
        let link = linked.remove(&p.id);
        let template = match ts.instance_for_project(p.id).await? {
            Some(i) if link.is_none() => {
                let tpl = s
                    .store
                    .operator()
                    .get_template(&i.template_id.to_string())
                    .await?;
                json!({ "slug": tpl.slug, "version": i.version })
            }
            _ => Value::Null,
        };
        let tools: Vec<Value> = ts
            .list_tools(p.id)
            .await?
            .into_iter()
            .map(|t| json!({ "name": t.name, "description": t.description, "enabled": t.enabled }))
            .collect();
        let mut row = json!({ "slug": p.slug, "name": p.name, "id": p.id, "template": template, "tools": tools });
        if let Some(link) = link {
            row["linked"] = link;
        }
        out.push(row);
    }
    out.sort_by(|a, b| a["slug"].as_str().cmp(&b["slug"].as_str()));
    Ok(Json(json!(out)))
}

async fn list_secrets(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let t = tenant(&s, &t).await?;
    Ok(Json(json!(s.store.tenant(t.id).list_secrets().await?)))
}

/// A project's access keys (never the keys themselves: the store keeps
/// only their hashes, and this answer carries no hash either).
async fn list_keys(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, project)): Path<(String, String)>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let t = tenant(&s, &t).await?;
    let ts = s.store.tenant(t.id);
    let p = ts.get_project_by_slug(&project).await?;
    Ok(Json(json!(ts.list_api_keys(p.id).await?)))
}

/// The tenant's key-holding users.
async fn list_users(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let ts = s.store.tenant(tenant(&s, &t).await?.id);
    let all = ts.list_projects().await?;
    let users: Vec<Value> = ts
        .list_users()
        .await?
        .iter()
        .map(|u| super::portal_api::user_json(&all, u))
        .collect();
    Ok(Json(json!(users)))
}

async fn create_key(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, project)): Path<(String, String)>,
    Json(b): Json<KeyBody>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("keys:write")?;
    let t = tenant(&s, &t).await?;
    let ts = s.store.tenant(t.id);
    let p = ts.get_project_by_slug(&project).await?;
    Ok((
        StatusCode::CREATED,
        Json(create_key_core(&s, t.id, &p, &b, None, &op.creator()).await?),
    ))
}

/// A key request: the usual input plus the person it acts for.
#[derive(Deserialize)]
pub(crate) struct KeyBody {
    #[serde(flatten)]
    pub input: ApiKeyInput,
    #[serde(default)]
    pub owner: Option<KeyOwner>,
}

fn owner_error(msg: &str) -> OpError {
    ValidationErrors::single("owner", msg).into()
}

/// Checks that `owner` belongs to the tenant and may reach project `p`.
async fn check_owner(ts: &TenantStore, p: &forge_core::Project, owner: KeyOwner) -> OpResult<()> {
    let (found, may_use) = match owner {
        KeyOwner::User(id) => match ts.get_user(id).await {
            Ok(u) => (true, u.projects.as_ref().is_none_or(|l| l.contains(&p.id))),
            Err(StoreError::NotFound(_)) => (false, false),
            Err(e) => return Err(e.into()),
        },
        // Someone who is a user gets keys as that user.
        KeyOwner::Member(id) if ts.user_for_member(id).await?.is_some() => (false, false),
        KeyOwner::Member(id) => match ts.get_member(id).await {
            Ok(m) => (true, m.can_use(p.id)),
            Err(StoreError::NotFound(_)) => (false, false),
            Err(e) => return Err(e.into()),
        },
    };
    if !found {
        return Err(owner_error("no such user or member in this workspace"));
    }
    if !may_use {
        return Err(owner_error("this person can't use the key's project"));
    }
    Ok(())
}

/// Issues an MCP access key (operator API and portal); the key itself is
/// in the answer, once. Every new key has an owner. `only_member` limits
/// member owners to that one member (the portal admin acting).
pub(crate) async fn create_key_core(
    s: &HostedState,
    tenant: TenantId,
    p: &forge_core::Project,
    b: &KeyBody,
    only_member: Option<Uuid>,
    by: &str,
) -> OpResult<Value> {
    let ts = s.store.tenant(tenant);
    match b.owner {
        None => return Err(owner_error("choose the user or member the key acts for")),
        Some(KeyOwner::Member(id)) if only_member.is_some_and(|me| me != id) => {
            return Err(owner_error(
                "you can give a key to a user or to yourself, not to another member",
            ))
        }
        Some(o) => check_owner(&ts, p, o).await?,
    }
    let mut input = b.input.clone();
    let cap = key_cap(s, tenant).await?;
    if let Some(days) = cap {
        let latest = Utc::now() + chrono::Duration::days(i64::from(days));
        match input.expires_at {
            Some(e) if e > latest + chrono::Duration::seconds(CAP_SLACK_SECS) => {
                return Err(ValidationErrors::single(
                    "expires_at",
                    format!("keys may last at most {days} days"),
                )
                .into())
            }
            Some(_) => {}
            None => input.expires_at = Some(latest),
        }
    }
    let (key, secret) = ts.create_api_key(p.id, &input, Some(by), b.owner).await?;
    let mut v = json!(key);
    v["key"] = json!(secret);
    Ok(v)
}

/// How far past the tenant's key lifetime cap an expiry may still be: a
/// browser whose clock runs a little ahead picks "the longest allowed".
const CAP_SLACK_SECS: i64 = 300;

/// The tenant's longest key lifetime in days, if it sets one.
async fn key_cap(s: &HostedState, tenant: TenantId) -> OpResult<Option<u32>> {
    Ok(s.store
        .operator()
        .get_tenant(tenant)
        .await?
        .policy
        .inbound
        .key_max_days)
}

/// Longest period an old key may keep working after a renewal.
const MAX_GRACE_SECS: i64 = 604_800;
const DEFAULT_GRACE_SECS: i64 = 86_400;

#[derive(Deserialize, Default)]
struct RenewBody {
    grace_secs: Option<i64>,
}

/// `name` without a trailing `-r{n}`.
fn renew_base(name: &str) -> &str {
    match name.rsplit_once("-r") {
        Some((base, n))
            if !base.is_empty() && !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) =>
        {
            base
        }
        _ => name,
    }
}

async fn renew_key(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, project, id)): Path<(String, String, Uuid)>,
    body: axum::body::Bytes,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("keys:write")?;
    let req: RenewBody = if body.iter().all(u8::is_ascii_whitespace) {
        RenewBody::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| OpError::BadRequest(e.to_string()))?
    };
    let grace = req.grace_secs.unwrap_or(DEFAULT_GRACE_SECS);
    if !(0..=MAX_GRACE_SECS).contains(&grace) {
        return Err(ValidationErrors::single(
            "grace_secs",
            format!("must be between 0 and {MAX_GRACE_SECS}"),
        )
        .into());
    }
    let t = tenant(&s, &t).await?;
    let ts = s.store.tenant(t.id);
    let p = ts.get_project_by_slug(&project).await?;
    let keys = ts.list_api_keys(p.id).await?;
    let old = keys
        .iter()
        .find(|k| k.id == id)
        .ok_or(StoreError::NotFound("access key"))?;
    if old.owner.is_none() {
        return Err(owner_error(
            "this key has no owner; recreate this key with an owner",
        ));
    }
    let base = renew_base(&old.name);
    let name = (1..)
        .map(|n| format!("{base}-r{n}"))
        .find(|c| !keys.iter().any(|k| k.name == *c))
        .expect("an unused suffix");
    // The new key lasts as long as the old one was meant to, from now,
    // never past the tenant's cap (no expiry stays none unless capped).
    let now = Utc::now();
    let lifetime = old.expires_at.map(|e| e - old.created_at);
    let capped = key_cap(&s, t.id)
        .await?
        .map(|days| chrono::Duration::days(i64::from(days)));
    let expires_at = match (lifetime, capped) {
        (Some(l), Some(c)) => Some(now + l.min(c)),
        (Some(l), None) => Some(now + l),
        (None, Some(c)) => Some(now + c),
        (None, None) => None,
    };
    let body = KeyBody {
        input: ApiKeyInput {
            name,
            tools: old.tools.clone(),
            expires_at,
        },
        owner: old.owner,
    };
    let new = create_key_core(&s, t.id, &p, &body, None, &op.creator()).await?;
    let grace_end = Utc::now() + chrono::Duration::seconds(grace);
    let old_end = old.expires_at.map_or(grace_end, |e| e.min(grace_end));
    ts.set_api_key_expiry(old.id, Some(old_end)).await?;
    audit(
        &s,
        &op,
        "key.renewed",
        t.id,
        &old.id.to_string(),
        json!({
            "project": p.slug,
            "old_key_id": old.id,
            "new_key_id": new["id"],
            "new_name": new["name"],
            "old_expires_at": old_end,
        }),
    )
    .await;
    Ok((StatusCode::CREATED, Json(new)))
}

async fn delete_key(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, id)): Path<(String, Uuid)>,
) -> OpResult<StatusCode> {
    op.need("keys:write")?;
    let t = tenant(&s, &t).await?;
    s.store.tenant(t.id).delete_api_key_by_id(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mcp_endpoints(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
    headers: HeaderMap,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let t = tenant(&s, &t).await?;
    // My projects answer on the base domain's short path.
    let origin = if s.cfg.home_builtin && s.cfg.default_tenant.as_deref() == Some(t.slug.as_str()) {
        format!("{}://{}", s.cfg.public_scheme, s.cfg.base_domain)
    } else {
        super::canonical_origin(&s, &t).await
    };
    let origin = with_port(&s.cfg, &headers, origin);
    let list: Vec<Value> = s
        .store
        .tenant(t.id)
        .list_projects()
        .await?
        .into_iter()
        .map(|p| json!({ "project": p.slug, "url": format!("{origin}/mcp/{}", p.slug) }))
        .collect();
    Ok(Json(json!(list)))
}

#[derive(Deserialize)]
struct CallsQuery {
    project: String,
    limit: Option<u32>,
    tool: Option<String>,
    status: Option<String>,
    origin: Option<String>,
    since: Option<DateTime<Utc>>,
    before: Option<DateTime<Utc>>,
}

async fn list_calls(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
    Query(q): Query<CallsQuery>,
) -> OpResult<Json<Value>> {
    op.need("calls:read")?;
    let t = tenant(&s, &t).await?;
    let ts = s.store.tenant(t.id);
    let p = ts.get_project_by_slug(&q.project).await?;
    let status = match q.status.as_deref().filter(|v| !v.is_empty()) {
        None => None,
        Some(v) => Some(CallStatus::parse(v).ok_or_else(|| {
            OpError::BadRequest(format!(
                "status must be ok, error or unknown_tool (got {v:?})"
            ))
        })?),
    };
    let nonempty = |v: Option<String>| v.filter(|v| !v.is_empty());
    let filter = CallFilter {
        tool: nonempty(q.tool),
        status,
        origin: nonempty(q.origin),
        since: q.since,
        before: q.before,
    };
    let calls = ts
        .list_calls(p.id, &filter, q.limit.unwrap_or(100).min(500))
        .await?;
    Ok(Json(json!(calls)))
}

/// The same shape checks as the project API, per bundle tool.
pub(crate) fn shape_check(bundle: &crate::bundle::Bundle) -> OpResult<()> {
    for (i, tool) in bundle.tools.iter().enumerate() {
        if let Err(crate::api::ApiError::Store(StoreError::Validation(mut v))) =
            crate::api::check_shape(&tool.input)
        {
            for f in &mut v.errors {
                f.field = format!("tools[{i}].{}", f.field);
            }
            return Err(v.into());
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub(crate) struct ImportBody {
    pub slug: String,
    pub name: String,
    /// The bundle file's text (YAML or JSON).
    bundle: Option<String>,
    #[serde(default)]
    conflict: forge_store::ConflictPolicy,
    /// Instead of `bundle`: the template (id or slug) to instantiate.
    pub template: Option<String>,
    /// The template version; the latest published one when absent.
    pub version: Option<i32>,
    #[serde(default)]
    pub variables: std::collections::BTreeMap<String, String>,
    pub rollout: Option<forge_core::Rollout>,
    #[serde(default)]
    pub keep_removed: bool,
    #[serde(flatten)]
    pub choice: SecretChoice,
}

#[derive(Deserialize)]
struct ImportQuery {
    /// Defaults to true: nothing is written unless `dry_run=false`.
    dry_run: Option<bool>,
}

/// Imports `bundle_text` into project `slug` (created when missing) under
/// the tenant's policy. `self_service` adds the portal's capability gate.
/// `choice` says who manages the project's secrets; the caller has checked
/// the scope for its values. Also returns the choice as it was saved.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn import_bundle(
    s: &HostedState,
    t: &Tenant,
    slug: &str,
    name: &str,
    bundle_text: &str,
    conflict: forge_store::ConflictPolicy,
    dry_run: bool,
    by: &str,
    self_service: bool,
    choice: SecretChoice,
) -> OpResult<(StatusCode, Value, SecretChoice)> {
    let ts = s.store.tenant(t.id);
    let existing = match ts.get_project_by_slug(slug).await {
        Ok(p) if ts.managed_source(p.id).await?.is_some() => return Err(OpError::Linked),
        Ok(p) => Some(p),
        Err(StoreError::NotFound(_)) => None,
        Err(e) => return Err(e.into()),
    };
    let mut bundle = crate::bundle::parse_bundle(bundle_text)?;
    shape_check(&bundle)?;
    if self_service {
        let errs = forge_hosted::policy::check_self_service(
            &bundle.auth_configs,
            &bundle.tools,
            &t.policy.capabilities,
        );
        if !errs.is_empty() {
            return Err(OpError::Policy(errs));
        }
    }
    let mut used = secret_names(&bundle.auth_configs, &bundle.db_connections);
    let (choice, owners) = match &existing {
        None => {
            let choice = choice.for_share();
            choice.check(&used)?;
            let owners = choice.over(&SecretOwners::default(), &BTreeSet::new());
            (choice, owners)
        }
        Some(p) => {
            let now = ts.secret_owners(p.id).await?;
            let secrets = ts.project_secrets(p.id).await?;
            let listed: BTreeSet<String> = secrets.into_iter().map(|x| x.name).collect();
            // A name with an owner isn't new, even when nothing uses it now.
            let mut known = listed.clone();
            known.extend(now.named.keys().cloned());
            let choice = choice.with_defaults(&used, &known);
            used.extend(listed);
            choice.check(&used)?;
            let owners = choice.over(&now, &known);
            (choice, owners)
        }
    };
    // A dry run saves no choice, so it asks whether the real one could.
    if let Some(p) = existing.as_ref().filter(|_| dry_run && !choice.is_empty()) {
        ts.check_owners_allowed(p.id, &owners).await?;
    }
    let mut set = ts
        .set_secrets(existing.as_ref().map(|p| p.id), &owners)
        .await?;
    set.extend(choice.given());
    let policy = forge_hosted::policy::check_bundle(
        &mut bundle.auth_configs,
        &mut bundle.db_connections,
        &mut bundle.tools,
        &t.policy,
        &set,
    )
    .map_err(OpError::Policy)?;
    let change = if dry_run || choice.is_empty() {
        None
    } else {
        Some(s.secrets.owner_change(t.id, &choice, by).await?)
    };
    let created = existing.is_none();
    let project = match existing {
        Some(p) => p,
        None => {
            ts.create_project(&forge_core::ProjectInput {
                name: name.to_owned(),
                slug: Some(slug.to_owned()),
            })
            .await?
        }
    };
    let result = async {
        crate::bundle::check_sql_tools(&ts, project.id, &bundle).await?;
        let parts = bundle.parts();
        // One transaction, so no tool runs with an owner the import didn't
        // choose, and a failure changes neither.
        match change {
            Some(change) => {
                ts.import_bundle_with_owners(project.id, &parts, conflict, change)
                    .await
            }
            // The tenant's own content; a self-service import has no choice.
            None if self_service && !dry_run => {
                ts.import_bundle_as_tenant(project.id, &parts, conflict)
                    .await
            }
            None => {
                ts.import_bundle_parts(project.id, &parts, conflict, dry_run)
                    .await
            }
        }
    }
    .await;
    // A dry run (or a failed import) leaves no new project behind.
    if created && (dry_run || result.is_err()) {
        ts.delete_project(project.id).await?;
    }
    let report = result?;
    if !dry_run {
        s.changes.notify(project.id);
        tracing::info!(tenant = %t.slug, project = %project.slug, by = %by, "bundle imported");
    }
    let status = if created && !dry_run {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        json!({
            "project": { "id": project.id, "slug": project.slug, "name": project.name },
            "report": report,
            "policy": policy,
            "dry_run": dry_run,
        }),
        choice,
    ))
}

/// Creates (or updates) a project from a bundle, under the tenant's policy.
async fn import_project(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
    Query(q): Query<ImportQuery>,
    Json(ShareBody(b)): Json<ShareBody<ImportBody>>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("tenants:write")?;
    need_values(&op, &b.choice)?;
    let dry_run = q.dry_run.unwrap_or(true);
    let t = tenant(&s, &t).await?;
    run_to_end(share_project(op, s, t, b, dry_run)).await
}

/// Makes the project, and removes it again after a dry run or a failure.
async fn share_project(
    op: Operator,
    s: HostedState,
    t: Tenant,
    b: ImportBody,
    dry_run: bool,
) -> OpResult<(StatusCode, Json<Value>)> {
    let bundle_text = match (&b.bundle, &b.template) {
        (Some(text), None) => text.clone(),
        (None, Some(_)) => {
            return super::templates::api::instantiate(&op, &s, &t, b, dry_run).await;
        }
        _ => {
            return Err(OpError::BadRequest(
                "send either `bundle` or `template`".into(),
            ))
        }
    };
    let (status, v, choice) = import_bundle(
        &s,
        &t,
        &b.slug,
        &b.name,
        &bundle_text,
        b.conflict,
        dry_run,
        &op.creator(),
        false,
        b.choice,
    )
    .await?;
    if !dry_run {
        audit_choice(&s, &op, &t, &b.slug, &choice).await;
    }
    Ok((status, Json(v)))
}

/// Changes a tool's `enabled`, `description`, `tags`, `response_shape` or
/// `require_approval`. On a tool from a template, only the fields its
/// template lets the instance change. A linked project's overrides need
/// `tenants:read` and `projects:write` instead of `tenants:write`.
async fn patch_tool(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, project, tool)): Path<(String, String, String)>,
    Json(b): Json<Value>,
) -> OpResult<Json<Value>> {
    // Neither scope: refused before saying whether the project exists.
    op.need("tenants:write")
        .or_else(|e| op.need("projects:write").map_err(|_| e))?;
    let t = tenant(&s, &t).await?;
    let ts = s.store.tenant(t.id);
    let found = ts.get_project_by_slug(&project).await;
    let linked = match &found {
        Ok(p) => ts.managed_source(p.id).await?.is_some(),
        Err(_) => false,
    };
    if linked {
        super::managed_projects::need_override(&op)?;
    } else {
        op.need("tenants:write")?;
    }
    let p = found?;
    Ok(Json(
        patch_tool_core(&s, &ts, &p, &tool, &b, &op.creator()).await?,
    ))
}

/// Changes what may be changed of a tool (operator API and portal): the
/// fields the template allows, for template tools.
pub(crate) async fn patch_tool_core(
    s: &HostedState,
    ts: &TenantStore,
    p: &forge_core::Project,
    tool: &str,
    b: &Value,
    by: &str,
) -> OpResult<Value> {
    let def = ts.get_tool_by_name(p.id, tool).await?;
    let Some(fields) = b.as_object() else {
        return Err(OpError::BadRequest("send a JSON object".into()));
    };
    let def = if ts.managed_source(p.id).await?.is_some() {
        super::managed_projects::override_tool(s, ts, p.id, &def, |input, allowed| {
            patch_input(input, fields, Some(allowed))
        })
        .await?
    } else {
        let allowed = match def.source.template_key() {
            Some((_, key)) => {
                Some(super::templates::api::overridable(s, ts, p.id, key, &def.kind).await?)
            }
            None => None,
        };
        let mut input = def.input();
        patch_input(&mut input, fields, allowed.as_ref())?;
        ts.update_tool(p.id, def.id, &input).await?
    };
    s.changes.notify(p.id);
    tracing::info!(project = %p.slug, tool = %def.name, enabled = def.enabled, by = %by, "tool changed");
    Ok(json!({
        "name": def.name,
        "enabled": def.enabled,
        "description": def.description,
        "tags": def.tags,
        "response_shape": def.response_shape,
        "require_approval": def.require_approval,
    }))
}

/// Applies a tool patch to `input`; `allowed` limits a template tool.
fn patch_input(
    input: &mut forge_core::ToolInput,
    fields: &serde_json::Map<String, Value>,
    allowed: Option<&std::collections::BTreeSet<String>>,
) -> Result<(), ValidationErrors> {
    let mut errs = ValidationErrors::default();
    for (k, v) in fields {
        const KNOWN: [&str; 5] = [
            "enabled",
            "description",
            "tags",
            "response_shape",
            "require_approval",
        ];
        if !KNOWN.contains(&k.as_str()) {
            errs.push(k, "can't be changed here");
            continue;
        }
        if allowed.is_some_and(|a| !a.contains(k)) {
            errs.push(k, format!("{k} is set by the template"));
            continue;
        }
        let bad = |errs: &mut ValidationErrors, what: &str| errs.push(k, format!("must be {what}"));
        match (k.as_str(), v) {
            ("enabled", Value::Bool(x)) => input.enabled = *x,
            ("require_approval", Value::Bool(x)) => input.require_approval = *x,
            ("enabled" | "require_approval", _) => bad(&mut errs, "true or false"),
            ("description", Value::String(x)) => input.description = x.clone(),
            ("description", _) => bad(&mut errs, "a string"),
            ("response_shape", Value::Null) => input.response_shape = None,
            ("response_shape", Value::String(x)) => input.response_shape = Some(x.clone()),
            ("response_shape", _) => bad(&mut errs, "a string or null"),
            (_, v) => match serde_json::from_value::<Vec<String>>(v.clone()) {
                Ok(tags) => input.tags = tags,
                Err(_) => bad(&mut errs, "a list of strings"),
            },
        }
    }
    errs.into_result()
}
