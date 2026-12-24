//! `/operator/v1` for people: tenant members, connected apps (OAuth
//! grants), one-time embed sign-in links, and the admin audit log, which
//! also records every change made through this API.

use std::sync::{Arc, Mutex};

use axum::extract::{MatchedPath, Path, Query, RawPathParams, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::Duration;
use forge_core::{Member, MemberRole, Tenant, TenantId, ValidationErrors};
use forge_store::{MemberPatch, NewMember, StoreError, TenantStore};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::operator_api::{tenant, OpError, OpResult, Operator};
use super::user_check::{self, valid_email};
use super::{safe_path, HostedState};

/// Longest an embed link may live, and its default.
const EMBED_MAX_SECS: i64 = 300;
const EMBED_DEFAULT_SECS: i64 = 120;

pub fn router() -> Router<HostedState> {
    Router::new()
        .route(
            "/tenants/{tenant}/members",
            get(list_members).post(add_member),
        )
        .route(
            "/tenants/{tenant}/members/{id}",
            patch(update_member).delete(remove_member),
        )
        .route("/tenants/{tenant}/grants", get(list_grants))
        .route("/tenants/{tenant}/grants/{id}", delete(revoke_grant))
        .route("/tenants/{tenant}/embed-sessions", post(embed_session))
        .route("/audit", get(list_audit))
}

// ---- members ----------------------------------------------------------------

pub(crate) const LOGIN_TAKEN: &str = "that login is already in use in this tenant";

/// Longest login, in characters.
pub(crate) const MAX_LOGIN: usize = 254;

/// The login rule for every login input: once trimmed, 1 to 254
/// characters without control characters. Any username or email; never
/// checked as an address. Callers store the trimmed value.
pub(crate) fn check_login(s: &str) -> ValidationErrors {
    let mut errs = ValidationErrors::default();
    let l = s.trim();
    let n = l.chars().count();
    if n == 0 || n > MAX_LOGIN {
        errs.push("login", format!("1 to {MAX_LOGIN} characters"));
    } else if l.chars().any(char::is_control) {
        errs.push("login", "no control characters");
    }
    errs
}

/// The login to save for `typed` in the tenant `slug`: always ends with
/// `-{slug}`, so it is unique across the install. Typed in full it isn't
/// doubled. Logins from before this rule stay as they are.
pub(crate) fn tenant_login(typed: &str, slug: &str) -> Result<String, ValidationErrors> {
    let typed = typed.trim();
    let suffix = format!("-{slug}");
    let at = typed.len().saturating_sub(suffix.len());
    let name = match typed.get(at..) {
        Some(end) if end.eq_ignore_ascii_case(&suffix) => typed[..at].trim_end(),
        _ => typed,
    };
    check_login(name).into_result()?;
    let full = format!("{name}{suffix}");
    if full.chars().count() > MAX_LOGIN {
        return Err(ValidationErrors::single(
            "login",
            format!("at most {MAX_LOGIN} characters, with `{suffix}` at the end"),
        ));
    }
    Ok(full)
}

/// Project slugs (or ids) to ids in this tenant.
pub(crate) async fn project_ids(ts: &TenantStore, keys: &[String]) -> OpResult<Vec<Uuid>> {
    let mut out = Vec::with_capacity(keys.len());
    for (i, k) in keys.iter().enumerate() {
        let p = match k.parse::<Uuid>() {
            Ok(id) => ts.get_project(id).await,
            Err(_) => ts.get_project_by_slug(k).await,
        };
        match p {
            Ok(p) => out.push(p.id),
            Err(forge_store::StoreError::NotFound(_)) => {
                return Err(ValidationErrors::single(
                    format!("projects[{i}]"),
                    "no such project in this tenant",
                )
                .into())
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(out)
}

/// Refuses a member who is a user's sign-in: they are managed as the user
/// and look like nobody here.
pub(crate) async fn not_a_users(ts: &TenantStore, id: Uuid) -> Result<(), StoreError> {
    match ts.user_for_member(id).await? {
        Some(_) => Err(StoreError::NotFound("member")),
        None => Ok(()),
    }
}

/// A member as the API shows it. Someone added by an embed link has no
/// email or subject of their own: those come from who signed in.
async fn member_json(s: &HostedState, ts: &TenantStore, m: &Member) -> OpResult<Value> {
    let (mut email, mut subject) = (m.email.clone(), m.subject.clone());
    if let (Some(id), true) = (m.identity_id, email.is_none() || subject.is_none()) {
        let who = s.store.operator().get_identity(id).await?;
        // A password admin's subject is internal; their login names them.
        if who.issuer != super::signin::LOCAL_ISSUER {
            email = email.or(who.email);
            subject = subject.or(Some(who.subject));
        }
    }
    let login = ts.account_for_member(m.id).await?.map(|a| a.login);
    let projects = match &m.projects {
        None => Value::Null,
        Some(ids) => {
            let all = ts.list_projects().await?;
            json!(ids
                .iter()
                .filter_map(|id| all.iter().find(|p| p.id == *id).map(|p| p.slug.clone()))
                .collect::<Vec<_>>())
        }
    };
    Ok(json!({
        "id": m.id,
        "email": email,
        "contact_email": m.contact_email,
        "subject": subject,
        "login": login,
        "role": m.role,
        "projects": projects,
        "signed_in": m.identity_id.is_some(),
        "created_at": m.created_at,
    }))
}

async fn list_members(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let ts = s.store.tenant(tenant(&s, &t).await?.id);
    Ok(Json(json!(members_json(&s, &ts).await?)))
}

/// Every member, as the operator API and the portal show them.
pub(crate) async fn members_json(s: &HostedState, ts: &TenantStore) -> OpResult<Vec<Value>> {
    let mut out = Vec::new();
    for m in ts.list_members().await? {
        out.push(member_json(s, ts, &m).await?);
    }
    Ok(out)
}

#[derive(Deserialize)]
pub(crate) struct AddMember {
    email: Option<String>,
    subject: Option<String>,
    role: MemberRole,
    projects: Option<Vec<String>>,
}

async fn add_member(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
    Json(b): Json<AddMember>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("members:write")?;
    let t = tenant(&s, &t).await?;
    Ok((
        StatusCode::CREATED,
        Json(add_member_core(&s, &t, b, &op.creator()).await?),
    ))
}

/// Adds a member (operator API and portal).
pub(crate) async fn add_member_core(
    s: &HostedState,
    t: &Tenant,
    b: AddMember,
    by: &str,
) -> OpResult<Value> {
    let ts = &s.store.tenant(t.id);
    let email = valid_email("email", b.email.as_deref())?;
    let projects = match &b.projects {
        Some(keys) => Some(project_ids(ts, keys).await?),
        None => None,
    };
    let new = NewMember {
        email: Some(email),
        subject: b.subject,
        role: b.role,
        projects,
    };
    // Before asking; adding them checks again.
    ts.check_member(&new).await?;
    let reach = (new.role, &new.projects);
    user_check::require(s, t, new.email.as_deref(), None, reach).await?;
    let m = ts.add_member(&new, by).await?;
    member_json(s, ts, &m).await
}

#[derive(Deserialize)]
pub(crate) struct UpdateMember {
    pub(crate) role: Option<MemberRole>,
    /// Absent: unchanged. `null`: every project.
    #[serde(default, deserialize_with = "serde_with_null::deserialize")]
    projects: Option<Option<Vec<String>>>,
}

/// `Option<Option<T>>` that tells an absent field from `null`.
pub(crate) mod serde_with_null {
    use serde::{Deserialize, Deserializer};
    pub fn deserialize<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        Option::<T>::deserialize(d).map(Some)
    }
}

async fn update_member(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, id)): Path<(String, Uuid)>,
    Json(b): Json<UpdateMember>,
) -> OpResult<Json<Value>> {
    op.need("members:write")?;
    let t = tenant(&s, &t).await?;
    Ok(Json(update_member_core(&s, &t, id, b).await?))
}

/// Changes a member's role or projects (operator API and portal).
pub(crate) async fn update_member_core(
    s: &HostedState,
    t: &Tenant,
    id: Uuid,
    b: UpdateMember,
) -> OpResult<Value> {
    let ts = &s.store.tenant(t.id);
    not_a_users(ts, id).await?;
    let projects = match b.projects {
        None => None,
        Some(None) => Some(None),
        Some(Some(keys)) => Some(Some(project_ids(ts, &keys).await?)),
    };
    let was = ts.get_member(id).await?;
    let before = Some((was.role, &was.projects));
    let after = (
        b.role.unwrap_or(was.role),
        projects.as_ref().unwrap_or(&was.projects),
    );
    let email = known_email(s, &was).await?;
    user_check::require(s, t, email.as_deref(), before, after).await?;
    let m = ts
        .update_member(
            id,
            &MemberPatch {
                role: b.role,
                projects,
            },
        )
        .await?;
    member_json(s, ts, &m).await
}

/// The email to ask the products about: the one given when they were added,
/// else the one they sign in with.
async fn known_email(s: &HostedState, m: &Member) -> OpResult<Option<String>> {
    if let Some(e) = m.contact_email.as_ref().or(m.email.as_ref()) {
        return Ok(Some(e.clone()));
    }
    Ok(match m.identity_id {
        Some(id) => s.store.operator().get_identity(id).await?.email,
        None => None,
    })
}

async fn remove_member(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, id)): Path<(String, Uuid)>,
) -> OpResult<StatusCode> {
    op.need("members:write")?;
    let ts = s.store.tenant(tenant(&s, &t).await?.id);
    not_a_users(&ts, id).await?;
    ts.remove_member(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- grants -----------------------------------------------------------------

async fn list_grants(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let ts = s.store.tenant(tenant(&s, &t).await?.id);
    Ok(Json(json!(grants_json(&s, &ts, None).await?)))
}

/// Connected apps (operator API and portal); with `only`, just the ones
/// that person approved.
pub(crate) async fn grants_json(
    s: &HostedState,
    ts: &TenantStore,
    only: Option<Uuid>,
) -> OpResult<Vec<Value>> {
    let projects = ts.list_projects().await?;
    let logins = ts.logins_by_identity().await?;
    let mut out = Vec::new();
    for g in ts.list_tenant_grants().await? {
        if only.is_some() && g.subject != only {
            continue;
        }
        let email = match g.subject {
            Some(id) => s
                .store
                .operator()
                .get_identity(id)
                .await
                .ok()
                .and_then(|i| i.email),
            None => None,
        };
        out.push(json!({
            "id": g.id,
            "client_name": g.client_name,
            "project": projects.iter().find(|p| p.id == g.project_id).map(|p| p.slug.clone()),
            "subject_email": email,
            // People who sign in with a password often have no email.
            "subject_login": g.subject.and_then(|id| logins.get(&id)),
            "created_at": g.created_at,
            "last_used_at": g.last_used_at,
        }));
    }
    Ok(out)
}

async fn revoke_grant(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, id)): Path<(String, Uuid)>,
) -> OpResult<StatusCode> {
    op.need("grants:write")?;
    s.store
        .tenant(tenant(&s, &t).await?.id)
        .delete_tenant_grant(id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- embed sessions ---------------------------------------------------------

#[derive(Deserialize)]
struct EmbedBody {
    subject: String,
    email: Option<String>,
    name: Option<String>,
    /// When given, the person's membership is created or set to this role.
    role: Option<MemberRole>,
    ttl_secs: Option<i64>,
    return_to: Option<String>,
}

/// Every problem with an embed-link request, by field.
fn check_embed(b: &EmbedBody) -> ValidationErrors {
    let mut errs = ValidationErrors::default();
    let bad_char = |t: &str| t.chars().any(char::is_control);
    let subject = b.subject.trim();
    if subject.is_empty() || subject.len() > 255 {
        errs.push("subject", "1 to 255 characters");
    } else if bad_char(subject) {
        errs.push("subject", "no control characters");
    }
    if let Some(email) = b.email.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        if let Err(bad) = valid_email("email", Some(email)) {
            errs.errors.extend(bad.errors);
        }
    }
    if let Some(name) = b.name.as_deref().map(str::trim) {
        if name.chars().count() > 200 || bad_char(name) {
            errs.push("name", "at most 200 characters, no control characters");
        }
    }
    let ttl = b.ttl_secs.unwrap_or(EMBED_DEFAULT_SECS);
    if !(1..=EMBED_MAX_SECS).contains(&ttl) {
        errs.push("ttl_secs", format!("1 to {EMBED_MAX_SECS} seconds"));
    }
    if b.return_to
        .as_deref()
        .is_some_and(|r| safe_path(r).is_none())
    {
        errs.push(
            "return_to",
            "a path on the tenant's host, starting with one /",
        );
    }
    errs
}

async fn embed_session(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
    Json(b): Json<EmbedBody>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("members:write")?;
    let t = tenant(&s, &t).await?;
    let errs = check_embed(&b);
    errs.into_result()?;
    let subject = b.subject.trim();
    let email = b.email.as_deref().map(str::trim).filter(|e| !e.is_empty());
    let name = b.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    let ttl = b.ttl_secs.unwrap_or(EMBED_DEFAULT_SECS);
    let token = s
        .store
        .tenant(t.id)
        .put_pending(
            "embed",
            &json!({
                "subject": subject, "email": email, "name": name,
                "role": b.role, "return_to": b.return_to, "by": op.creator(),
            }),
            Duration::seconds(ttl),
        )
        .await?;
    let mut url = url::Url::parse(&format!(
        "{}/auth/embed",
        super::canonical_origin(&s, &t).await
    ))
    .map_err(|e| OpError::Internal(e.to_string()))?;
    url.query_pairs_mut().append_pair("token", &token);
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "url": url.as_str(),
            "expires_at": chrono::Utc::now() + Duration::seconds(ttl),
        })),
    ))
}

// ---- audit ------------------------------------------------------------------

#[derive(Deserialize)]
struct AuditQuery {
    tenant: Option<String>,
    limit: Option<i64>,
}

async fn list_audit(
    op: Operator,
    State(s): State<HostedState>,
    Query(q): Query<AuditQuery>,
) -> OpResult<Json<Value>> {
    op.need("audit:read")?;
    let t = match q.tenant.as_deref().filter(|t| !t.is_empty()) {
        Some(key) => Some(tenant(&s, key).await?.id),
        None => None,
    };
    let rows = s
        .store
        .operator()
        .list_audit(t, q.limit.unwrap_or(100))
        .await?;
    Ok(Json(json!(rows)))
}

/// Filled in by the [`Operator`] extractor so the audit layer knows who
/// made the change.
#[derive(Clone, Default)]
pub(crate) struct AuditActor(pub Arc<Mutex<Option<(String, crate::workspace::OperatorId)>>>);

/// Records every successful change (not GETs) made through the operator
/// API: the route, the concrete path and the tenant. Bodies are never
/// recorded, so secret values can't end up in the log.
pub(crate) async fn audit_layer(
    State(s): State<HostedState>,
    mut req: Request,
    next: Next,
) -> Response {
    use axum::RequestExt;
    let method = req.method().clone();
    if method == Method::GET || method == Method::HEAD {
        return next.run(req).await;
    }
    let matched = req.extensions().get::<MatchedPath>().cloned();
    let params = req.extract_parts::<RawPathParams>().await.ok();
    let actor = AuditActor::default();
    req.extensions_mut().insert(actor.clone());
    let path = req.uri().path().to_owned();
    let route = matched
        .map(|m| m.as_str().to_owned())
        .unwrap_or_else(|| path.clone());
    let tenant_key = params.and_then(|p| {
        p.iter()
            .find(|(k, _)| *k == "tenant")
            .map(|(_, v)| v.to_owned())
    });
    let resp = next.run(req).await;
    if !resp.status().is_success() {
        return resp;
    }
    let strip = |p: &str| p.strip_prefix("/operator/v1").unwrap_or(p).to_owned();
    let (route, target) = (strip(&route), strip(&path));
    // A new tenant is named in the response, not the path.
    let (resp, created): (Response, Option<TenantId>) = if route == "/tenants" {
        let (parts, body) = resp.into_parts();
        let bytes = axum::body::to_bytes(body, 1 << 20)
            .await
            .unwrap_or_default();
        let id = serde_json::from_slice::<Tenant>(&bytes).ok().map(|t| t.id);
        (
            Response::from_parts(parts, axum::body::Body::from(bytes)),
            id,
        )
    } else {
        (resp, None)
    };
    let tenant_id = match (created, tenant_key) {
        (Some(id), _) => Some(id),
        (None, Some(key)) => tenant(&s, &key).await.ok().map(|t| t.id),
        (None, None) => None,
    };
    let (who, details) = actor
        .0
        .lock()
        .ok()
        .and_then(|a| a.clone())
        .map(|(w, id)| (w, json!(id)))
        .unwrap_or_else(|| ("operator:unknown".into(), Value::Null));
    if let Err(e) = s
        .store
        .operator()
        .record_audit(
            &who,
            &format!("{method} {route}"),
            tenant_id,
            Some(&target),
            &details,
        )
        .await
    {
        tracing::error!(error = %e, "could not record an admin audit entry");
    }
    resp
}

#[cfg(test)]
mod login_tests {
    use super::check_login;

    #[test]
    fn logins_are_trimmed_bounded_and_printable() {
        assert!(check_login(" ann ").errors.is_empty());
        assert!(check_login("not an address").errors.is_empty());
        assert!(check_login(&"y".repeat(254)).errors.is_empty());
        for bad in ["", "   ", "a\u{7}b", "a\nb"] {
            assert_eq!(check_login(bad).errors.len(), 1, "{bad:?}");
        }
        assert_eq!(check_login(&"y".repeat(255)).errors[0].field, "login");
    }
}

#[cfg(test)]
mod embed_tests {
    use super::*;

    fn body(v: Value) -> EmbedBody {
        serde_json::from_value(v).unwrap()
    }
    fn fields(b: Value) -> Vec<String> {
        check_embed(&body(b))
            .errors
            .iter()
            .map(|e| e.field.clone())
            .collect()
    }

    #[test]
    fn a_plain_request_is_fine() {
        assert!(fields(json!({ "subject": "u-1", "email": "ana@example.com", "name": "Ana", "role": "member", "ttl_secs": 60, "return_to": "/servers" })).is_empty());
        assert!(fields(json!({ "subject": "u-1" })).is_empty());
    }

    #[test]
    fn each_bad_field_is_named() {
        assert_eq!(fields(json!({ "subject": "  " })), ["subject"]);
        assert_eq!(
            fields(json!({ "subject": "a
b" })),
            ["subject"]
        );
        assert_eq!(
            fields(json!({ "subject": "u", "email": "not-an-email" })),
            ["email"]
        );
        assert_eq!(fields(json!({ "subject": "u", "email": "a@b" })), ["email"]);
        assert_eq!(
            fields(json!({ "subject": "u", "email": "a b@c.com" })),
            ["email"]
        );
        assert_eq!(
            fields(json!({ "subject": "u", "name": "x".repeat(201) })),
            ["name"]
        );
        assert_eq!(
            fields(json!({ "subject": "u", "ttl_secs": 0 })),
            ["ttl_secs"]
        );
        assert_eq!(
            fields(json!({ "subject": "u", "ttl_secs": 301 })),
            ["ttl_secs"]
        );
        assert_eq!(
            fields(json!({ "subject": "u", "return_to": "//evil.example" })),
            ["return_to"]
        );
        assert_eq!(
            fields(json!({ "subject": "", "email": "x", "ttl_secs": -1 })),
            ["subject", "email", "ttl_secs"]
        );
    }

    #[test]
    fn a_blank_email_or_name_counts_as_not_given() {
        assert!(fields(json!({ "subject": "u", "email": "  ", "name": "" })).is_empty());
    }
}
