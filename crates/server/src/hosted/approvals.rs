//! Calls waiting for approval, kept in Postgres so any server can take the
//! answer. The server holding a call keeps its real arguments and is the
//! only one that runs it.

use forge_core::ApprovalDecision;
use forge_mcp::approvals::{ApprovalFuture, Decision, PendingApproval, SharedApprovals};
use forge_mcp::{Caller, PersonKind};
use forge_store::{NewPendingApproval, StoreError, TenantStore};
use uuid::Uuid;

/// [`SharedApprovals`] on the `pending_approvals` table.
pub struct PgApprovals;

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
    if let Some(email) = &person.email {
        return email.clone();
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
            store.open_approval(&new).await.map_err(|e| match e {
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
        _store: &'a TenantStore,
        _call: &'a PendingApproval,
        _caller: &'a Caller,
    ) -> ApprovalFuture<'a, ()> {
        Box::pin(async {})
    }
}
