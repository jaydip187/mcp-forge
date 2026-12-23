//! Calls waiting for a person's approval.
//!
//! A pending call can be answered from two places: the MCP client (form
//! elicitation, when it supports it) and the web UI's Approvals page. Both go
//! through [`Approvals::decide`], so whichever answers first wins. Hosted mode
//! keeps waiting calls in its database instead ([`SharedApprovals`]).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use forge_core::ApprovalDecision;
use forge_store::TenantStore;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::Caller;

/// How often the holder of a shared call looks for its answer.
pub const LOOK_EVERY: Duration = Duration::from_secs(1);
/// Every how many looks it also says the call is still held.
pub const RENEW_EVERY_LOOKS: u32 = 5;

/// A call waiting for approval, as the web UI lists it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PendingApproval {
    pub id: Uuid,
    pub project_id: Uuid,
    pub tool_id: Uuid,
    pub tool_name: String,
    /// MCP client as `name version`, when known.
    pub client: Option<String>,
    /// Arguments as the call log records them (secret-looking values redacted).
    pub arguments: Value,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// Whether the client was also asked (form elicitation).
    pub asked_client: bool,
}

/// The answer to a pending call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub decision: ApprovalDecision,
    pub by: Option<String>,
}

pub type ApprovalFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Waiting calls kept where every server can see them. The server holding a
/// call looks for the answer with [`poll`](Self::poll).
pub trait SharedApprovals: Send + Sync {
    /// Lists the call as waiting. The error is what the agent is told.
    fn open<'a>(
        &'a self,
        store: &'a TenantStore,
        call: &'a PendingApproval,
        caller: &'a Caller,
    ) -> ApprovalFuture<'a, Result<(), String>>;

    /// The answer, if there is one; `renew` also says the call is still held.
    fn poll<'a>(
        &'a self,
        store: &'a TenantStore,
        id: Uuid,
        renew: bool,
    ) -> ApprovalFuture<'a, Option<Decision>>;

    /// Ends the wait with `d` unless a person answered first. Returns the
    /// answer that stands; never an approval that couldn't be recorded.
    fn end<'a>(
        &'a self,
        store: &'a TenantStore,
        id: Uuid,
        d: Decision,
    ) -> ApprovalFuture<'a, Decision>;

    /// The client was asked but couldn't show the prompt.
    fn prompt_failed<'a>(
        &'a self,
        store: &'a TenantStore,
        call: &'a PendingApproval,
        caller: &'a Caller,
    ) -> ApprovalFuture<'a, ()>;
}

/// The HTTP request a call came in with, as an extension of that request.
#[derive(Clone)]
pub struct Connection {
    /// Cancelled once the client can't get the answer any more.
    pub gone: CancellationToken,
    /// Whether the credential behind the request would still be accepted.
    pub still_allowed: Arc<dyn Fn() -> ApprovalFuture<'static, bool> + Send + Sync>,
}

/// Ends the wait when the call is dropped without an answer.
pub(crate) struct EndOnDrop {
    pub shared: Arc<dyn SharedApprovals>,
    pub store: TenantStore,
    pub id: Uuid,
    pub armed: bool,
}

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.armed {
            let (shared, store, id) = (self.shared.clone(), self.store.clone(), self.id);
            rt.spawn(async move {
                let cancelled = Decision {
                    decision: ApprovalDecision::Cancelled,
                    by: None,
                };
                shared.end(&store, id, cancelled).await;
            });
        }
    }
}

struct Entry {
    pending: PendingApproval,
    reply: oneshot::Sender<Decision>,
}

/// Registry of calls waiting for approval. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct Approvals {
    inner: Arc<Mutex<HashMap<Uuid, Entry>>>,
    /// Whether a web UI can answer (false in stdio and hosted mode).
    has_ui: bool,
    /// What a client that can't ask is told when nobody else can answer.
    no_way: &'static str,
    /// Where hosted mode keeps waiting calls, instead of `inner`.
    shared: Option<Arc<dyn SharedApprovals>>,
    /// Cancelled when the server stops (for `shared`).
    closing: CancellationToken,
}

impl Default for Approvals {
    fn default() -> Self {
        Self {
            inner: Arc::default(),
            has_ui: true,
            no_way: NO_WAY_TO_APPROVE,
            shared: None,
            closing: CancellationToken::new(),
        }
    }
}

impl Approvals {
    /// A registry nobody can answer from a web UI (stdio mode).
    pub fn without_ui() -> Self {
        Self {
            has_ui: false,
            ..Self::default()
        }
    }

    /// Hosted mode before [`Approvals::shared`] is set up: only a client
    /// that can ask (elicitation) can get a call approved.
    pub fn hosted() -> Self {
        Self {
            has_ui: false,
            no_way: NO_WAY_TO_APPROVE_HOSTED,
            ..Self::default()
        }
    }

    /// Hosted mode: waiting calls live in `shared`, answered on a page or in
    /// the client.
    pub fn shared(shared: Arc<dyn SharedApprovals>) -> Self {
        Self {
            shared: Some(shared),
            ..Self::default()
        }
    }

    pub(crate) fn shared_store(&self) -> Option<&Arc<dyn SharedApprovals>> {
        self.shared.as_ref()
    }

    pub(crate) fn closing(&self) -> &CancellationToken {
        &self.closing
    }

    pub fn has_ui(&self) -> bool {
        self.has_ui
    }

    /// The refusal for a call nobody can approve (no web UI, no elicitation).
    pub fn no_way_to_approve(&self) -> &'static str {
        self.no_way
    }

    /// Registers a pending call; the receiver gets the decision.
    pub fn open(&self, pending: PendingApproval) -> oneshot::Receiver<Decision> {
        let (reply, rx) = oneshot::channel();
        self.lock().insert(pending.id, Entry { pending, reply });
        rx
    }

    /// Pending calls, oldest first.
    pub fn list(&self) -> Vec<PendingApproval> {
        let mut all: Vec<_> = self.lock().values().map(|e| e.pending.clone()).collect();
        all.sort_by_key(|p| p.created_at);
        all
    }

    pub fn get(&self, id: Uuid) -> Option<PendingApproval> {
        self.lock().get(&id).map(|e| e.pending.clone())
    }

    /// Answers a pending call. `false` if it was no longer pending.
    pub fn decide(&self, id: Uuid, decision: ApprovalDecision, by: Option<String>) -> bool {
        let Some(entry) = self.lock().remove(&id) else {
            return false;
        };
        // The waiter may have gone away (client disconnected); that's fine.
        let _ = entry.reply.send(Decision { decision, by });
        true
    }

    /// Cancels every pending call (server shutting down).
    pub fn cancel_all(&self) {
        self.closing.cancel();
        let drained: Vec<Entry> = self.lock().drain().map(|(_, e)| e).collect();
        for e in drained {
            let _ = e.reply.send(Decision {
                decision: ApprovalDecision::Cancelled,
                by: None,
            });
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Entry>> {
        self.inner.lock().expect("approvals lock poisoned")
    }
}

/// What the agent is told when a call wasn't approved.
pub fn not_approved_text(d: &Decision, timeout_secs: u32) -> String {
    match d.decision {
        ApprovalDecision::Approved => unreachable!("approved calls run"),
        ApprovalDecision::Denied => format!(
            "Not run: this tool needs a person's approval and {} denied this call. \
             Don't retry it unless the user asks you to.",
            d.by.as_deref().unwrap_or("someone")
        ),
        ApprovalDecision::TimedOut => format!(
            "Not run: this tool needs a person's approval and nobody answered within \
             {timeout_secs} seconds. Ask the user to approve it (in mcp-forge under \
             Approvals, or in this client) and then try again."
        ),
        ApprovalDecision::Cancelled => "Not run: the approval request was cancelled \
             (the server stopped or the connection closed)."
            .into(),
    }
}

/// What a hosted agent is told when nobody answered in time.
pub fn nobody_answered_hosted(timeout_secs: u32) -> String {
    format!(
        "Not run: this tool needs a person's approval and nobody answered within {timeout_secs} \
         seconds. Ask the user to have it approved on the workspace's Approvals page (by them, or \
         by an administrator of the workspace) and then try again."
    )
}

/// The tool isn't what the person approved any more.
pub const TOOL_CHANGED: &str =
    "Not run: this tool changed while the call was waiting. Call it again.";

/// The key, sign-in or membership behind the call is gone.
pub const ACCESS_LOST: &str = "Not run: the caller lost access while the call was waiting.";

/// Shown when nobody could ever answer: stdio mode and no elicitation.
pub const NO_WAY_TO_APPROVE: &str = "Not run: this tool needs a person's approval, but this \
     client can't show approval prompts and stdio mode has no web UI. Connect over HTTP \
     (mcp-forge serve) to approve calls in the browser, or turn off approval for this tool.";

/// [`NO_WAY_TO_APPROVE`] for hosted mode, which has no web UI to point at.
pub const NO_WAY_TO_APPROVE_HOSTED: &str = "Not run: this tool needs a person's approval, and \
     this app can't ask for it. Use an MCP client that supports approval prompts \
     (elicitation), or ask the workspace owner to turn off approval for this tool.";

#[cfg(test)]
#[path = "../tests/unit/approvals.rs"]
mod tests;
