//! Calls waiting for approval, kept in Postgres so any server can take the
//! answer. The server holding a call keeps its real arguments and is the
//! only one that runs it.
//!
//! In the portal people answer their own calls and administrators anyone's;
//! in the dashboard the operator's team answers calls in My projects.

use std::sync::Arc;

use axum::extract::{RawPathParams, State};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use forge_core::ApprovalDecision;
use forge_mcp::approvals::{ApprovalFuture, Decision, PendingApproval, SharedApprovals};
use forge_mcp::{Caller, PersonKind};
use forge_store::{NewPendingApproval, Store, StoreError, TenantStore, WaitingApproval, HOME_REF};
use serde_json::{json, Value};
use uuid::Uuid;

use super::operator_api::{OpResult, Operator};
use super::portal_api::{Portal, PortalResult};
use super::{HostedConfig, HostedState};

pub fn portal_router() -> Router<HostedState> {
    let mut r = Router::new();
    for prefix in ["", "/t/{tenant}"] {
        let p = format!("{prefix}/portal/api/approvals");
        r = r
            .route(&p, get(portal_list))
            .route(&format!("{p}/{{id}}/approve"), post(portal_approve))
            .route(&format!("{p}/{{id}}/deny"), post(portal_deny));
    }
    r
}

pub fn operator_router() -> Router<HostedState> {
    Router::new()
        .route("/approvals", get(list_approvals))
        .route("/approvals/{id}/approve", post(approve_call))
        .route("/approvals/{id}/deny", post(deny_call))
}

/// Whether a request only refreshes the list. Open pages do that every few
/// seconds, so it doesn't count as someone being there.
pub(super) fn is_refresh(parts: &Parts) -> bool {
    parts.method == Method::GET && parts.uri.path().ends_with("/approvals")
}

const GONE: StoreError = StoreError::NotFound("pending approval");

/// A waiting call as shown: without whose identity it is.
fn shown(c: &WaitingApproval) -> Value {
    json!({
        "id": c.id,
        "project_id": c.project_id,
        "project_name": c.project_name,
        "project_slug": c.project_slug,
        "tool_id": c.tool_id,
        "tool_name": c.tool_name,
        "client": c.client,
        "asked_by": c.asked_by,
        "arguments": c.arguments,
        "created_at": c.created_at,
        "expires_at": c.expires_at,
        "seconds_left": c.seconds_left,
        "asked_client": c.asked_client,
    })
}

fn id_in(params: &RawPathParams) -> Result<Uuid, StoreError> {
    params
        .iter()
        .find(|(k, _)| *k == "id")
        .and_then(|(_, v)| v.parse().ok())
        .ok_or(GONE)
}

/// Records the answer, or says the call isn't waiting any more.
async fn answer(
    ts: &TenantStore,
    id: Uuid,
    decision: ApprovalDecision,
    by: &str,
) -> Result<StatusCode, StoreError> {
    if ts.decide_approval(id, decision, by).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(GONE)
    }
}

impl Portal {
    /// Administrators answer every call; others their own, in projects they
    /// can use.
    fn may_answer(&self, c: &WaitingApproval) -> bool {
        self.admin().is_ok()
            || (c.identity == Some(self.who.identity.id) && self.who.member.can_use(c.project_id))
    }
}

async fn portal_list(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    let own = p.admin().is_err().then_some(p.who.identity.id);
    let calls = p.store(&s).list_approvals(own).await?;
    Ok(Json(
        calls
            .iter()
            .filter(|c| p.may_answer(c))
            .map(shown)
            .collect(),
    ))
}

async fn portal_answer(
    s: &HostedState,
    p: &Portal,
    params: &RawPathParams,
    decision: ApprovalDecision,
) -> PortalResult<StatusCode> {
    p.write()?;
    let (ts, id) = (p.store(s), id_in(params)?);
    if !p.may_answer(&ts.get_approval(id).await?) {
        return Err(GONE.into());
    }
    let who = &p.who;
    let email = who.identity.email.as_ref().or(who.member.email.as_ref());
    let by = match email {
        Some(e) => e.clone(),
        None => match ts.account_for_member(who.member.id).await? {
            Some(a) => a.login,
            None => who
                .identity
                .name
                .clone()
                .unwrap_or_else(|| "someone".into()),
        },
    };
    Ok(answer(&ts, id, decision, &by).await?)
}

async fn portal_approve(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    portal_answer(&s, &p, &params, ApprovalDecision::Approved).await
}

async fn portal_deny(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    portal_answer(&s, &p, &params, ApprovalDecision::Denied).await
}

/// The My projects tenant, the only one the operator's team answers for.
async fn home(s: &HostedState) -> OpResult<Option<TenantStore>> {
    let Some(slug) = &s.cfg.default_tenant else {
        return Ok(None);
    };
    let t = s.store.operator().tenant_by_slug(slug).await?;
    Ok(Some(s.store.tenant(t.id)))
}

async fn list_approvals(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    op.need("projects:write")?;
    let calls = match home(&s).await? {
        Some(ts) => ts.list_approvals(None).await?,
        None => vec![],
    };
    Ok(Json(calls.iter().map(shown).collect()))
}

async fn operator_answer(
    s: &HostedState,
    op: &Operator,
    params: &RawPathParams,
    decision: ApprovalDecision,
) -> OpResult<StatusCode> {
    op.need("projects:write")?;
    let ts = home(s).await?.ok_or(GONE)?;
    Ok(answer(&ts, id_in(params)?, decision, &op.name).await?)
}

async fn approve_call(
    op: Operator,
    State(s): State<HostedState>,
    params: RawPathParams,
) -> OpResult<StatusCode> {
    operator_answer(&s, &op, &params, ApprovalDecision::Approved).await
}

async fn deny_call(
    op: Operator,
    State(s): State<HostedState>,
    params: RawPathParams,
) -> OpResult<StatusCode> {
    operator_answer(&s, &op, &params, ApprovalDecision::Denied).await
}

/// [`SharedApprovals`] on the `pending_approvals` table.
pub struct PgApprovals {
    store: Store,
    cfg: Arc<HostedConfig>,
}

impl PgApprovals {
    pub fn new(store: Store, cfg: Arc<HostedConfig>) -> Self {
        Self { store, cfg }
    }

    /// Queues `approval.requested` for a call its client doesn't ask about.
    /// In the background: the call waits for its answer either way.
    fn announce(&self, store: &TenantStore, call: &PendingApproval, asked_by: String) {
        let (all, cfg, ts) = (self.store.clone(), self.cfg.clone(), store.clone());
        let (id, project_id) = (call.id, call.project_id);
        // Never the arguments, not even hidden ones.
        let mut data = json!({
            "approval_id": id,
            "project_id": project_id,
            "tool": call.tool_name,
            "asked_by": asked_by,
            "client": call.client,
            "expires_at": call.expires_at,
        });
        tokio::spawn(async move {
            let queued = async {
                let t = all.operator().get_tenant(ts.tenant()).await?;
                data["tenant_id"] = json!(t.id);
                data["tenant"] = json!(t.slug);
                data["project"] = json!(ts.get_project(project_id).await?.slug);
                // Calls in My projects are answered in the dashboard.
                let site = if t.external_ref.as_deref() == Some(HOME_REF) {
                    format!("{}://{}", cfg.public_scheme, cfg.base_domain)
                } else {
                    super::origin_of(&all, &cfg, &t).await
                };
                data["url"] = json!(format!("{site}/#/approvals"));
                let key = format!("{EVENT}:{id}");
                all.operator()
                    .enqueue_event(EVENT, &data, &key, Utc::now())
                    .await
            };
            if let Err(e) = queued.await {
                tracing::error!(error = %e, event = EVENT, "could not queue a webhook event");
            }
        });
    }
}

const EVENT: &str = "approval.requested";

const NOT_SAVED: &str = "Not run: this tool needs a person's approval, and the request for it \
                         couldn't be saved. Try again in a moment.";

/// Who a call acts for, as the person answering sees it.
async fn asked_by(store: &TenantStore, caller: &Caller) -> String {
    let Some(key) = &caller.key else {
        return "unknown".into();
    };
    let Some(person) = &key.person else {
        return format!("{} (access key)", key.name);
    };
    let identity = match &person.kind {
        PersonKind::KeyUser { login, .. } => return format!("{login} (access key)"),
        PersonKind::Identity(id) => *id,
    };
    if let Some(name) = person.login().or(person.email.as_deref()) {
        return name.to_owned();
    }
    // A password account without an email: its login.
    let login = async {
        let m = store.member_by_identity(identity).await.ok()??;
        Some(store.account_for_member(m.id).await.ok()??.login)
    };
    login.await.unwrap_or_else(|| key.name.clone())
}

fn cancelled() -> Decision {
    Decision {
        decision: ApprovalDecision::Cancelled,
        by: None,
    }
}

impl SharedApprovals for PgApprovals {
    fn open<'a>(
        &'a self,
        store: &'a TenantStore,
        call: &'a PendingApproval,
        caller: &'a Caller,
    ) -> ApprovalFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let new = NewPendingApproval {
                id: call.id,
                project_id: call.project_id,
                tool_id: call.tool_id,
                tool_name: call.tool_name.clone(),
                client: call.client.clone(),
                asked_by: asked_by(store, caller).await,
                identity: caller
                    .key
                    .as_ref()
                    .and_then(|k| k.person.as_ref()?.identity_id()),
                arguments: call.arguments.clone(),
                asked_client: call.asked_client,
                timeout: (call.expires_at - call.created_at)
                    .to_std()
                    .unwrap_or_default(),
            };
            let saved = store.open_approval(&new).await;
            if saved.is_ok() && !call.asked_client {
                self.announce(store, call, new.asked_by);
            }
            saved.map_err(|e| match e {
                StoreError::Conflict(why) => format!(
                    "Not run: this tool needs a person's approval, and {why}. Try again when some \
                     have been answered."
                ),
                e => {
                    tracing::error!(error = %e, tool = %call.tool_name, "could not save an approval request");
                    NOT_SAVED.into()
                }
            })
        })
    }

    fn poll<'a>(
        &'a self,
        store: &'a TenantStore,
        id: Uuid,
        renew: bool,
    ) -> ApprovalFuture<'a, Option<Decision>> {
        Box::pin(async move {
            match store.poll_approval(id, renew).await {
                Ok(answer) => answer.map(|(decision, by)| Decision { decision, by }),
                // The project was deleted, and the request with it.
                Err(StoreError::NotFound(_)) => Some(cancelled()),
                Err(e) => {
                    tracing::warn!(error = %e, "could not look for an approval; trying again");
                    None
                }
            }
        })
    }

    fn end<'a>(
        &'a self,
        store: &'a TenantStore,
        id: Uuid,
        d: Decision,
    ) -> ApprovalFuture<'a, Decision> {
        Box::pin(async move {
            match store.end_approval(id, d.decision, d.by.as_deref()).await {
                Ok((decision, by)) => Decision { decision, by },
                // An approval is never assumed.
                Err(e) => {
                    tracing::warn!(error = %e, "could not end an approval request; the call isn't run");
                    if d.decision == ApprovalDecision::Approved {
                        cancelled()
                    } else {
                        d
                    }
                }
            }
        })
    }

    fn prompt_failed<'a>(
        &'a self,
        store: &'a TenantStore,
        call: &'a PendingApproval,
        caller: &'a Caller,
    ) -> ApprovalFuture<'a, ()> {
        Box::pin(async move {
            let who = asked_by(store, caller).await;
            self.announce(store, call, who);
        })
    }
}
