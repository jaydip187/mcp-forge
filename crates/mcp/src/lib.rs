//! `rmcp` server handler backed by the store: one handler serves one project.
//!
//! Tool definitions are read from the store on every request, so edits are
//! visible immediately. Tool-list changes are announced to connected clients
//! through a [`ChangeBus`]: as `notifications/tools/list_changed` for
//! initialize-based sessions and through `subscriptions/listen` for
//! 2026-07-28 clients.

pub mod approvals;
pub mod chain;
pub mod context;
pub mod fault;
pub mod oauth;
pub mod snapshot;

use std::sync::Arc;
use std::time::{Duration, Instant};

use std::collections::HashMap;

use forge_core::{
    logged_arguments, logged_error, ApprovalDecision, ApprovalRecord, AuditEntry, CallEntry,
    CallStatus, DbConnection, HttpMethod, ProjectSettings, SecretResolver, SqlMode, SqlSpec,
    ToolDef, ToolKind, WAITING_ON_PROVIDER,
};
use forge_exec_http::shape::{shape_body, ShapeOptions};
use forge_exec_http::{ExecError, HttpExecutor, HttpOutcome};
use forge_exec_nosql::{NosqlExecutor, NosqlOutcome};
use forge_exec_sql::{SqlError, SqlExecutor, SqlOutcome};
use forge_store::{Store, StoreError, TenantStore};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ClientResult, ContentBlock,
    DiscoverResult, ElicitRequest, ElicitRequestParams, ElicitationAction, ElicitationSchema,
    GetPromptRequestParams, GetPromptResponse, GetPromptResult, Implementation,
    InitializeRequestParams, InitializeResult, ListPromptsResult, ListResourcesResult,
    ListToolsResult, PaginatedRequestParams, PromptMessage, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, ResourceContents, Role, ServerCapabilities,
    ServerConfig, ServerRequest, SubscriptionFilter, Tool, ToolAnnotations,
};
use rmcp::service::{
    ElicitationMode, NotificationContext, Peer, PeerRequestOptions, RequestContext,
    SubscriptionContext,
};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::{json, Map, Value};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Upstream error bodies are cut to this many characters in tool results.
pub const MAX_ERROR_BODY_CHARS: usize = 4_000;

/// Broadcasts "tools of project X changed" to every live MCP session, and
/// owns the snapshot cache those sessions read from.
#[derive(Clone)]
pub struct ChangeBus {
    tx: broadcast::Sender<Uuid>,
    pub snapshots: snapshot::Snapshots,
    /// Also tells other processes (hosted mode with Redis); set once.
    publish: Arc<std::sync::OnceLock<Publisher>>,
}

/// Sends "project X changed" to other processes.
pub type Publisher = Arc<dyn Fn(Uuid) + Send + Sync>;

impl std::fmt::Debug for ChangeBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeBus")
            .field("snapshots", &self.snapshots)
            .field("publishes", &self.publish.get().is_some())
            .finish()
    }
}

impl Default for ChangeBus {
    fn default() -> Self {
        Self::new()
    }
}

impl ChangeBus {
    pub fn new() -> Self {
        Self {
            tx: broadcast::channel(64).0,
            snapshots: snapshot::Snapshots::default(),
            publish: Arc::default(),
        }
    }

    /// Call after any write that changes what agents see in the project.
    /// Drops its cached snapshot, tells live sessions, and tells other
    /// processes when a publisher is set.
    pub fn notify(&self, project_id: Uuid) {
        self.notify_local(project_id);
        if let Some(p) = self.publish.get() {
            p(project_id);
        }
    }

    /// [`notify`](Self::notify) for this process only: for changes another
    /// process announced.
    pub fn notify_local(&self, project_id: Uuid) {
        self.snapshots.invalidate(project_id);
        // No receivers just means nobody is connected.
        let _ = self.tx.send(project_id);
    }

    /// Makes [`notify`](Self::notify) also call `p`. Only the first call
    /// counts; `false` if a publisher was already set.
    pub fn set_publisher(&self, p: Publisher) -> bool {
        self.publish.set(p).is_ok()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Uuid> {
        self.tx.subscribe()
    }
}

/// The executors tool calls run on: HTTP upstreams, SQL and NoSQL databases.
#[derive(Clone)]
pub struct Executors {
    pub http: HttpExecutor,
    pub sql: SqlExecutor,
    pub nosql: NosqlExecutor,
    /// Calls waiting for a person's approval, shared with the web UI.
    pub approvals: approvals::Approvals,
    /// Admits tool calls and lowers their limits (hosted mode); none
    /// self-hosted.
    pub gate: Option<Arc<dyn CallGate>>,
    /// Signs identity assertions (hosted mode); none self-hosted.
    pub identity: Option<Arc<dyn forge_core::IdentitySigner>>,
    /// Where upstream OAuth tokens are kept: per project self-hosted, per
    /// person hosted.
    pub tokens: Arc<dyn forge_store::TokenVault>,
}

/// Holds what a running tool call took (a concurrency slot) until dropped.
pub struct CallPermit(#[allow(dead_code)] Option<Box<dyn std::any::Any + Send + Sync>>);

impl CallPermit {
    pub fn holding(hold: impl std::any::Any + Send + Sync) -> Self {
        Self(Some(Box::new(hold)))
    }

    pub fn none() -> Self {
        Self(None)
    }
}

/// Why a [`CallGate`] turned a call away.
#[derive(Debug, Clone)]
pub struct Refusal {
    /// What the agent (or the test console) is told.
    pub text: String,
    /// How long to wait when a limit was hit; `None` when the gate itself
    /// failed.
    pub retry_after: Option<Duration>,
}

pub type GateFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<CallPermit, Refusal>> + Send + 'a>>;

/// Decides whether a tool call may run now, after any approval. A refusal's
/// text becomes the tool's error result.
pub trait CallGate: Send + Sync {
    fn enter<'a>(&'a self, project_id: Uuid, tool: &'a ToolDef) -> GateFuture<'a>;
    /// Lower timeout and response-size ceilings for the project's calls.
    fn clamp(&self, project_id: Uuid) -> Option<forge_exec_http::CallLimits>;
}

impl Executors {
    pub fn new(secrets: Arc<dyn SecretResolver>) -> Self {
        Self {
            http: HttpExecutor::new(secrets.clone()),
            sql: SqlExecutor::new(secrets.clone()),
            nosql: NosqlExecutor::new(secrets),
            approvals: approvals::Approvals::default(),
            gate: None,
            identity: None,
            tokens: Arc::new(forge_store::LocalTokens),
        }
    }

    /// Executors for hosted mode: private-network egress always blocked and
    /// file databases (SQLite, DuckDB) refused. Until `approvals` is set to
    /// [`approvals::Approvals::shared`], a tool needing approval can only be
    /// approved in a client that can ask (elicitation).
    pub fn hosted(secrets: Arc<dyn SecretResolver>) -> Self {
        Self {
            http: HttpExecutor::with_egress(
                secrets.clone(),
                forge_exec_http::egress::EgressPolicy {
                    block_private: true,
                },
            ),
            sql: SqlExecutor::new(secrets.clone())
                .with_forbidden_drivers(&[forge_core::Driver::Sqlite, forge_core::Driver::Duckdb])
                .with_host_check(public_hosts_only()),
            nosql: NosqlExecutor::new(secrets).with_host_check(public_hosts_only()),
            approvals: approvals::Approvals::hosted(),
            gate: None,
            identity: None,
            tokens: Arc::new(forge_store::LocalTokens),
        }
    }

    /// Keeps upstream OAuth tokens in `vault`.
    pub fn with_tokens(mut self, vault: Arc<dyn forge_store::TokenVault>) -> Self {
        self.tokens = vault;
        self
    }

    /// Signs identity assertions for tools that send them.
    pub fn with_identity(mut self, signer: Arc<dyn forge_core::IdentitySigner>) -> Self {
        self.identity = Some(signer);
        self
    }

    /// Checks every tool call with `gate` first.
    pub fn with_gate(mut self, gate: Arc<dyn CallGate>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Sends HTTP tool calls and OAuth token requests under `policy`.
    /// Pending approvals are kept.
    pub fn with_egress(mut self, policy: forge_exec_http::egress::EgressPolicy) -> Self {
        let secrets = self.http.secrets();
        let agent = self.http.user_agent().to_owned();
        self.http = HttpExecutor::with_egress(secrets, policy)
            .with_user_agent(&agent)
            .expect("the agent was valid before");
        self
    }

    /// Sends `user_agent` on upstream requests.
    pub fn with_user_agent(mut self, user_agent: &str) -> Result<Self, String> {
        self.http = self.http.with_user_agent(user_agent)?;
        Ok(self)
    }
}

/// Meta-tools listed instead of the real tools when a project has
/// `tool_search` on: agents find tools by keyword, then call them by name.
pub const SEARCH_TOOL: &str = "search_tools";
pub const CALL_TOOL: &str = "call_tool";
const DEFAULT_SEARCH_LIMIT: usize = 8;
const MAX_SEARCH_LIMIT: usize = 25;

/// MCP handler for a single project.
#[derive(Clone)]
pub struct ForgeMcp {
    store: TenantStore,
    project_id: Uuid,
    exec: Executors,
    changes: ChangeBus,
}

impl ForgeMcp {
    pub fn new(store: TenantStore, project_id: Uuid, exec: Executors, changes: ChangeBus) -> Self {
        Self {
            store,
            project_id,
            exec,
            changes,
        }
    }

    /// The project's cached snapshot (see [`snapshot`]).
    async fn snapshot(&self) -> Result<Arc<snapshot::ProjectSnapshot>, ErrorData> {
        self.changes
            .snapshots
            .get(&self.store, self.project_id)
            .await
            .map_err(internal)
    }

    async fn settings(&self) -> Result<ProjectSettings, ErrorData> {
        Ok(self.snapshot().await?.settings.clone())
    }

    /// Enabled tools that pass the project's filters and the access key's
    /// tool list.
    async fn exposed_tools(
        &self,
        settings: &ProjectSettings,
        key: Option<&KeyScope>,
    ) -> Result<Vec<ToolDef>, ErrorData> {
        let snap = self.snapshot().await?;
        let (conns, by_name) = (&snap.conns, &snap.by_name);
        Ok(snap
            .tools
            .iter()
            .filter(|t| {
                exposed(settings, t, conns)
                    && key.is_none_or(|k| k.allows(&t.name))
                    && !(settings.read_only
                        && matches!(t.kind, ToolKind::Chain(_))
                        && chain::tool_writes(t, by_name, conns, 0))
            })
            .cloned()
            .collect())
    }

    /// All the project's tools by name (chains look their steps up).
    async fn tools_by_name(&self) -> Result<HashMap<String, ToolDef>, ErrorData> {
        Ok(self.snapshot().await?.by_name.clone())
    }

    /// The project's DB connections by id (SQL tool descriptions use them).
    async fn connections(&self) -> Result<HashMap<Uuid, DbConnection>, ErrorData> {
        Ok(self.snapshot().await?.conns.clone())
    }

    async fn call_named(
        &self,
        name: &str,
        args: &Map<String, Value>,
        settings: &ProjectSettings,
        caller: &Caller,
        peer: &Peer<RoleServer>,
        ct: &CancellationToken,
    ) -> Result<CallToolResult, ErrorData> {
        let snap = self.snapshot().await?;
        let conns = snap.conns.clone();
        let found = snap.by_name.get(name).cloned();
        let tool = match found {
            Some(t) if exposed(settings, &t, &conns) && caller.allows(&t.name) => t,
            _ => {
                let entry = CallEntry {
                    id: Uuid::new_v4(),
                    project_id: self.project_id,
                    ts: chrono::Utc::now(),
                    tool_id: None,
                    tool_name: name.to_owned(),
                    origin: caller.origin.to_owned(),
                    client: caller.client.clone(),
                    arguments: logged_arguments(args),
                    status: CallStatus::UnknownTool,
                    duration_ms: 0,
                    response_chars: 0,
                    upstream_status: None,
                    error: Some(format!("unknown tool `{name}`")),
                    approval: None,
                    api_key: caller.key_name(),
                    parent_id: caller.parent,
                    trace_id: forge_core::current_trace_id(),
                };
                log_call(&self.store, settings, &entry).await;
                return Err(ErrorData::invalid_params(
                    format!("unknown tool `{name}`"),
                    None,
                ));
            }
        };
        let mut caller = caller.clone();
        let needs_approval = match &tool.kind {
            ToolKind::Chain(_) => {
                let by_name = self.tools_by_name().await?;
                if settings.read_only && chain::tool_writes(&tool, &by_name, &conns, 0) {
                    return Err(ErrorData::invalid_params(
                        format!("unknown tool `{name}`"),
                        None,
                    ));
                }
                chain::needs_approval(&tool, &by_name, 0)
            }
            _ => tool.require_approval,
        };
        if needs_approval {
            let mut answer = self
                .await_approval(&tool, args, settings, &caller, peer, ct)
                .await;
            // Someone else may have taken a while to answer: run only the
            // tool they were shown, for a caller who may still use it.
            if self.exec.approvals.shared_store().is_some() {
                if let Ok(approved) = &answer {
                    let why = if !self.unchanged(&tool, &snap.by_name).await {
                        Some(approvals::TOOL_CHANGED.to_owned())
                    } else if !caller.still_allowed().await {
                        Some(approvals::ACCESS_LOST.to_owned())
                    } else if ct.is_cancelled() || caller.is_gone() {
                        let d = approvals::Decision {
                            decision: ApprovalDecision::Cancelled,
                            by: None,
                        };
                        Some(approvals::not_approved_text(
                            &d,
                            settings.approval_timeout_secs,
                        ))
                    } else {
                        None
                    };
                    if let Some(why) = why {
                        let record = ApprovalRecord {
                            decision: ApprovalDecision::Cancelled,
                            decided_by: None,
                            wait_ms: approved.wait_ms,
                        };
                        answer = Err((record, why));
                    }
                }
            }
            match answer {
                Ok(record) => caller.approval = Some(record),
                Err((record, text)) => {
                    let entry = CallEntry {
                        id: Uuid::new_v4(),
                        project_id: self.project_id,
                        ts: chrono::Utc::now(),
                        tool_id: Some(tool.id),
                        tool_name: tool.name.clone(),
                        origin: caller.origin.to_owned(),
                        client: caller.client.clone(),
                        arguments: logged_arguments(args),
                        status: CallStatus::NotApproved,
                        duration_ms: record.wait_ms,
                        response_chars: text.chars().count() as u64,
                        upstream_status: None,
                        error: Some(logged_error(&text)),
                        approval: Some(record),
                        api_key: caller.key_name(),
                        parent_id: caller.parent,
                        trace_id: forge_core::current_trace_id(),
                    };
                    log_call(&self.store, settings, &entry).await;
                    return Ok(result(true, text));
                }
            }
        }
        // After approval: waiting for a person doesn't hold a slot.
        let _permit =
            match enter_gate(&self.store, &self.exec, &tool, args, settings, &caller).await {
                Ok(p) => p,
                Err(r) => return Ok(result(true, r.text)),
            };
        let run = run_tool(&self.store, &self.exec, &tool, args, settings, &caller)
            .await
            .map_err(internal)?;
        tracing::info!(
            tool = name,
            kind = tool.kind.type_name(),
            ok = !run.is_error,
            status = match &run.outcome {
                RunOutcome::Http(Ok(o)) => Some(o.status),
                _ => None,
            },
            "tool call"
        );
        Ok(result(run.is_error, run.text))
    }

    /// Waits for a person to approve a call: asks the client (form
    /// elicitation) and lists it in the web UI; the first answer wins.
    /// `Ok` when approved, else the record and the text for the agent.
    async fn await_approval(
        &self,
        tool: &ToolDef,
        args: &Map<String, Value>,
        settings: &ProjectSettings,
        caller: &Caller,
        peer: &Peer<RoleServer>,
        ct: &CancellationToken,
    ) -> Result<ApprovalRecord, (ApprovalRecord, String)> {
        use approvals::{Decision, PendingApproval};
        let started = Instant::now();
        let approvals = &self.exec.approvals;
        let can_elicit = peer
            .supported_elicitation_modes()
            .contains(&ElicitationMode::Form);
        if let Some(shared) = approvals.shared_store() {
            return self
                .await_shared(shared, tool, args, settings, caller, peer, ct, can_elicit)
                .await;
        }
        if !approvals.has_ui() && !can_elicit {
            let record = ApprovalRecord {
                decision: ApprovalDecision::Cancelled,
                decided_by: None,
                wait_ms: 0,
            };
            return Err((record, approvals.no_way_to_approve().into()));
        }
        let id = Uuid::new_v4();
        let now = chrono::Utc::now();
        let timeout_secs = settings.approval_timeout_secs;
        let arguments = logged_arguments(args);
        let mut rx = approvals.open(PendingApproval {
            id,
            project_id: self.project_id,
            tool_id: tool.id,
            tool_name: tool.name.clone(),
            client: caller.client.clone(),
            arguments: arguments.clone(),
            created_at: now,
            expires_at: now + chrono::Duration::seconds(i64::from(timeout_secs)),
            asked_client: can_elicit,
        });
        // Older protocols only: 2026-07-28 forbids server-to-client requests,
        // so those clients get an error here and rely on the web UI.
        let mut handle = if can_elicit {
            ask_client(peer, caller.server_name(settings), &tool.name, &arguments).await
        } else {
            None
        };
        let client_label = caller.client.clone().or_else(|| Some("MCP client".into()));
        let mut elicit_open = handle.is_some();
        let sleep = tokio::time::sleep(Duration::from_secs(u64::from(timeout_secs)));
        tokio::pin!(sleep);
        let decision = loop {
            tokio::select! {
                biased;
                d = &mut rx => break d.unwrap_or(Decision {
                    decision: ApprovalDecision::Cancelled,
                    by: None,
                }),
                answer = async {
                    match handle.as_mut() {
                        Some(h) => (&mut h.rx).await,
                        None => std::future::pending().await,
                    }
                }, if elicit_open => {
                    elicit_open = false;
                    let decision = match answer {
                        Ok(Ok(ClientResult::ElicitResult(r))) => Some(match r.action {
                            ElicitationAction::Accept => ApprovalDecision::Approved,
                            _ => ApprovalDecision::Denied,
                        }),
                        // The client failed to ask; keep waiting for the web UI.
                        _ => (!approvals.has_ui()).then_some(ApprovalDecision::Cancelled),
                    };
                    if let Some(d) = decision {
                        approvals.decide(id, d, client_label.clone());
                    }
                }
                () = &mut sleep => {
                    approvals.decide(id, ApprovalDecision::TimedOut, None);
                }
                () = ct.cancelled() => {
                    approvals.decide(id, ApprovalDecision::Cancelled, None);
                }
            }
        };
        if let Some(h) = handle.filter(|_| elicit_open) {
            // Answered elsewhere: close the client's prompt.
            let _ = h.cancel(Some("answered somewhere else".into())).await;
        }
        let record = approval_record(&tool.name, &decision, started);
        if record.decision == ApprovalDecision::Approved {
            Ok(record)
        } else {
            let text = approvals::not_approved_text(&decision, timeout_secs);
            Err((record, text))
        }
    }

    /// [`await_approval`](Self::await_approval) with the waiting call kept
    /// in the hosted database: answered on a page, on any server, or in the
    /// client.
    #[allow(clippy::too_many_arguments)]
    async fn await_shared(
        &self,
        shared: &Arc<dyn approvals::SharedApprovals>,
        tool: &ToolDef,
        args: &Map<String, Value>,
        settings: &ProjectSettings,
        caller: &Caller,
        peer: &Peer<RoleServer>,
        ct: &CancellationToken,
        can_elicit: bool,
    ) -> Result<ApprovalRecord, (ApprovalRecord, String)> {
        use approvals::{Decision, EndOnDrop, PendingApproval};
        let started = Instant::now();
        let store = &self.store;
        let timeout_secs = settings.approval_timeout_secs;
        let now = chrono::Utc::now();
        let unanswered = |decision| Decision { decision, by: None };
        let call = PendingApproval {
            id: Uuid::new_v4(),
            project_id: self.project_id,
            tool_id: tool.id,
            tool_name: tool.name.clone(),
            client: caller.client.clone(),
            arguments: logged_arguments(args),
            created_at: now,
            expires_at: now + chrono::Duration::seconds(i64::from(timeout_secs)),
            asked_client: can_elicit,
        };
        // Armed first: a caller leaving during `open` must not leave a row.
        let mut guard = EndOnDrop {
            shared: shared.clone(),
            store: store.clone(),
            id: call.id,
            armed: true,
        };
        if let Err(text) = shared.open(store, &call, caller).await {
            guard.armed = false;
            let decision = unanswered(ApprovalDecision::Cancelled);
            return Err((approval_record(&tool.name, &decision, started), text));
        }
        let mut handle = if can_elicit {
            let h = ask_client(
                peer,
                caller.server_name(settings),
                &tool.name,
                &call.arguments,
            )
            .await;
            if h.is_none() {
                shared.prompt_failed(store, &call, caller).await;
            }
            h
        } else {
            None
        };
        let mut open = handle.is_some();
        let sleep = tokio::time::sleep(Duration::from_secs(u64::from(timeout_secs)));
        tokio::pin!(sleep);
        let mut look = tokio::time::interval(approvals::LOOK_EVERY);
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut looks = 0u32;
        let closing = approvals::Approvals::closing(&self.exec.approvals);
        let gone = caller
            .connection
            .as_ref()
            .map(|c| c.gone.clone())
            .unwrap_or_default();
        let decision = loop {
            tokio::select! {
                biased;
                // The caller is gone, or this server is stopping: the call
                // can't run here, whatever anyone answered.
                () = async { tokio::select! {
                    () = ct.cancelled() => {},
                    () = gone.cancelled() => {},
                    () = closing.cancelled() => {},
                } } => {
                    let d = unanswered(ApprovalDecision::Cancelled);
                    shared.end(store, call.id, d.clone()).await;
                    break d;
                }
                answer = async {
                    match handle.as_mut() {
                        Some(h) => (&mut h.rx).await,
                        None => std::future::pending().await,
                    }
                }, if open => {
                    open = false;
                    match answer {
                        Ok(Ok(ClientResult::ElicitResult(r))) => {
                            let d = Decision {
                                decision: match r.action {
                                    ElicitationAction::Accept => ApprovalDecision::Approved,
                                    _ => ApprovalDecision::Denied,
                                },
                                by: caller.client.clone().or_else(|| Some("MCP client".into())),
                            };
                            break shared.end(store, call.id, d).await;
                        }
                        // The client failed to ask; the page still can.
                        _ => shared.prompt_failed(store, &call, caller).await,
                    }
                }
                // A last-second answer stands.
                () = &mut sleep => {
                    break shared.end(store, call.id, unanswered(ApprovalDecision::TimedOut)).await;
                }
                found = async {
                    look.tick().await;
                    looks = looks.wrapping_add(1);
                    shared.poll(store, call.id, looks.is_multiple_of(approvals::RENEW_EVERY_LOOKS)).await
                } => {
                    if let Some(d) = found {
                        break d;
                    }
                }
            }
        };
        guard.armed = false;
        if let Some(h) = handle.filter(|_| open) {
            // Answered elsewhere: close the client's prompt.
            let _ = h.cancel(Some("answered somewhere else".into())).await;
        }
        let record = approval_record(&tool.name, &decision, started);
        match decision.decision {
            ApprovalDecision::Approved => Ok(record),
            ApprovalDecision::TimedOut => {
                Err((record, approvals::nobody_answered_hosted(timeout_secs)))
            }
            _ => {
                let text = approvals::not_approved_text(&decision, timeout_secs);
                Err((record, text))
            }
        }
    }

    /// Whether `tool`, and every tool it runs as a chain, is still exactly
    /// what it was in `before`, read past the cache. `false` if unknown.
    async fn unchanged(&self, tool: &ToolDef, before: &HashMap<String, ToolDef>) -> bool {
        self.changes.snapshots.invalidate(self.project_id);
        let Ok(now) = self.snapshot().await else {
            return false;
        };
        let Some(current) = now.by_name.get(&tool.name) else {
            return false;
        };
        // `exposed` doesn't look inside chains.
        let writes = matches!(current.kind, ToolKind::Chain(_))
            && chain::tool_writes(current, &now.by_name, &now.conns, 0);
        exposed(&now.settings, current, &now.conns)
            && !(now.settings.read_only && writes)
            && chain::same(tool, current, before, &now.by_name, 0)
    }

    async fn search(
        &self,
        args: &Map<String, Value>,
        settings: &ProjectSettings,
        key: Option<&KeyScope>,
    ) -> Result<CallToolResult, ErrorData> {
        let Some(query) = args.get("query").and_then(Value::as_str) else {
            return Ok(result(
                true,
                "Invalid arguments:\n- `query`: required argument is missing".into(),
            ));
        };
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_SEARCH_LIMIT, |l| {
                (l as usize).clamp(1, MAX_SEARCH_LIMIT)
            });
        let tools = self.exposed_tools(settings, key).await?;
        let conns = self.connections().await?;
        let by_name = self.tools_by_name().await?;
        let hits = search_tools(&tools, query, limit);
        if hits.is_empty() {
            return Ok(result(
                false,
                format!(
                    "No tools match `{query}`. Try other words, or an empty query to list some tools."
                ),
            ));
        }
        let found: Vec<Value> = hits
            .iter()
            .map(|t| {
                let m = mcp_tool(t, &by_name, &conns);
                json!({ "name": m.name, "description": m.description, "input_schema": m.input_schema })
            })
            .collect();
        Ok(result(
            false,
            serde_json::to_string(&found).expect("JSON serializes"),
        ))
    }
}

fn result(is_error: bool, text: String) -> CallToolResult {
    let content = vec![ContentBlock::text(text)];
    if is_error {
        CallToolResult::error(content)
    } else {
        CallToolResult::success(content)
    }
}

/// Ranks tools against a keyword query (name > tags > path > description).
/// An empty query returns the first `limit` tools.
pub fn search_tools<'a>(tools: &'a [ToolDef], query: &str, limit: usize) -> Vec<&'a ToolDef> {
    let terms: Vec<String> = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();
    if terms.is_empty() {
        return tools.iter().take(limit).collect();
    }
    let mut scored: Vec<(u32, &ToolDef)> = tools
        .iter()
        .filter_map(|t| {
            let name = t.name.to_lowercase();
            let desc = t.description.to_lowercase();
            let path = match &t.kind {
                ToolKind::Http(h) => h.path_template.to_lowercase(),
                ToolKind::Sql(_) => String::new(),
                ToolKind::Graphql(g) => g.operation_name.clone().unwrap_or_default().to_lowercase(),
                ToolKind::Nosql(n) => n.target.to_lowercase(),
                ToolKind::Chain(c) => c
                    .steps
                    .iter()
                    .map(|st| st.tool.to_lowercase())
                    .collect::<Vec<_>>()
                    .join(" "),
            };
            let score: u32 = terms
                .iter()
                .map(|term| {
                    let term = term.as_str();
                    let mut s = 0;
                    if name.contains(term) {
                        s += 5;
                    }
                    if t.tags.iter().any(|tag| tag.to_lowercase().contains(term)) {
                        s += 3;
                    }
                    if path.contains(term) {
                        s += 2;
                    }
                    if desc.contains(term) {
                        s += 1;
                    }
                    s
                })
                .sum();
            (score > 0).then_some((score, t))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored.into_iter().take(limit).map(|(_, t)| t).collect()
}

fn search_tool_defs() -> Vec<Tool> {
    let search = Tool::new(
        SEARCH_TOOL,
        "Find tools in this server by keywords (e.g. \"create issue\"). Returns matching tool names, \
         descriptions and input schemas. Call one with call_tool.",
        json_object(json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Words describing what you want to do." },
                "limit": {
                    "type": "integer", "minimum": 1, "maximum": MAX_SEARCH_LIMIT,
                    "description": "Most results to return (default 8)."
                }
            },
            "required": ["query"],
            "additionalProperties": false
        })),
    )
    .with_annotations(ToolAnnotations::new().read_only(true).open_world(false));
    let call = Tool::new(
        CALL_TOOL,
        "Call a tool found with search_tools, passing arguments as its input schema describes.",
        json_object(json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "Tool name from search_tools." },
                "arguments": { "type": "object", "description": "Arguments for that tool." }
            },
            "required": ["name"],
            "additionalProperties": false
        })),
    )
    .with_annotations(ToolAnnotations::new().open_world(true));
    vec![search, call]
}

fn json_object(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => unreachable!("schema literal is an object"),
    }
}

/// What the executor returned, before it became agent text.
#[derive(Debug)]
pub enum RunOutcome {
    Http(Result<HttpOutcome, ExecError>),
    Sql(Result<SqlOutcome, SqlError>),
    Nosql(Result<NosqlOutcome, SqlError>),
    Chain(chain::ChainTrace),
}

/// Result of running a tool: the raw outcome plus exactly what the agent sees.
#[derive(Debug)]
pub struct ToolRun {
    pub outcome: RunOutcome,
    pub is_error: bool,
    pub text: String,
    /// The whole error when `text` doesn't tell it all. Only for the
    /// operator's test run, never for the caller or the call log.
    pub full_error: Option<String>,
    /// Set when shaping (jq, null stripping or the size cap) changed the body.
    pub shaped: Option<String>,
}

/// Whether agents can see a tool: the project's filters, plus read-only
/// projects hide SQL tools that write.
fn exposed(settings: &ProjectSettings, t: &ToolDef, conns: &HashMap<Uuid, DbConnection>) -> bool {
    if !settings.exposes(t) {
        return false;
    }
    match (&t.kind, connection_of(t, conns)) {
        (ToolKind::Sql(spec), Some(c)) if settings.read_only => {
            !forge_exec_sql::tool_writes(spec, c)
        }
        (ToolKind::Nosql(spec), Some(c)) if settings.read_only => {
            !forge_exec_nosql::tool_writes(spec, c)
        }
        _ => true,
    }
}

/// Who made a call: recorded in the call log and the write audit.
#[derive(Clone)]
pub struct Caller {
    /// `mcp` (an agent) or `console` (the UI test console).
    pub origin: &'static str,
    /// MCP client as `name version`, or the signed-in user.
    pub client: Option<String>,
    /// Set once a person approved the call.
    pub approval: Option<ApprovalRecord>,
    /// The access key the call came in with (HTTP only).
    pub key: Option<KeyScope>,
    /// The chain call this call is a step of.
    pub parent: Option<Uuid>,
    /// How many chains deep this call runs.
    pub depth: usize,
    /// The request the call came in with (hosted mode).
    pub connection: Option<approvals::Connection>,
    /// What the server is called there, when it isn't mcp-forge.
    pub server_name: Option<ServerName>,
}

/// The name MCP clients show for servers without one of their own. The
/// server attaches it to an `/mcp` request, like [`KeyScope`]; without it
/// that is "mcp-forge".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerName(pub Arc<str>);

/// The software's own name.
const DEFAULT_NAME: &str = "mcp-forge";

/// The project's name for its server, else the install's, else ours.
fn server_name<'a>(settings: &'a ProjectSettings, install: Option<&'a ServerName>) -> &'a str {
    let install = install.map_or(DEFAULT_NAME, |n| &n.0);
    settings.branding().0.unwrap_or(install)
}

/// What the server attached to the HTTP request behind an MCP request.
fn attached<T: Clone + Send + Sync + 'static>(ext: &rmcp::model::Extensions) -> Option<T> {
    ext.get::<http::request::Parts>()?.extensions.get().cloned()
}

/// What an access key lets a connection see and call. The server attaches
/// it to each `/mcp` request (as an extension of the HTTP request).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyScope {
    pub name: String,
    /// `None` = every tool agents can see.
    pub tools: Option<Vec<String>>,
    /// The signed-in person behind the connection (OAuth sign-in, hosted
    /// mode); `None` for access keys.
    pub person: Option<Person>,
}

/// Who a hosted MCP connection acts for, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub kind: PersonKind,
    /// The subject named upstream (identity assertions, token exchange).
    pub subject: String,
    pub email: Option<String>,
    /// The login of a tenant user who also signs in; `None` for everyone
    /// else (a [`PersonKind::KeyUser`] carries its own).
    pub user_login: Option<String>,
    pub tenant_id: Uuid,
    pub tenant: String,
    pub project: String,
}

/// What kind of person a connection acts for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonKind {
    /// Someone who signs in: the identity's id in mcp-forge (stable per
    /// issuer and subject).
    Identity(Uuid),
    /// A tenant user without a sign-in, calling with their own access key:
    /// no identity, so no per-person upstream tokens.
    KeyUser { user_id: Uuid, login: String },
}

impl Person {
    /// A tenant user acting through their access key: subject
    /// `user|{user_id}`, no email.
    pub fn key_user(
        user_id: Uuid,
        login: String,
        tenant_id: Uuid,
        tenant: String,
        project: String,
    ) -> Self {
        Self {
            subject: format!("user|{user_id}"),
            kind: PersonKind::KeyUser { user_id, login },
            email: None,
            user_login: None,
            tenant_id,
            tenant,
            project,
        }
    }

    /// The signed-in identity, if this person has one.
    pub fn identity_id(&self) -> Option<Uuid> {
        match &self.kind {
            PersonKind::Identity(id) => Some(*id),
            PersonKind::KeyUser { .. } => None,
        }
    }

    /// The login of a tenant user, whether they signed in or not.
    pub fn login(&self) -> Option<&str> {
        match &self.kind {
            PersonKind::KeyUser { login, .. } => Some(login),
            PersonKind::Identity(_) => self.user_login.as_deref(),
        }
    }
}

/// The error for a tool that needs a person, called with an access key.
pub fn needs_person_error(tool: &str) -> String {
    format!("tool `{tool}` needs a signed-in person: connect with OAuth sign-in, not an access key")
}

/// The error for a tool that needs a person's own upstream connection,
/// called with a user's access key.
pub fn key_user_error(tool: &str) -> String {
    format!("tool `{tool}` needs a person who signs in; a user's access key can't use it")
}

impl KeyScope {
    pub fn allows(&self, tool: &str) -> bool {
        self.tools
            .as_ref()
            .is_none_or(|t| t.iter().any(|n| n == tool))
    }

    /// The scope of the HTTP request behind an MCP request, if any.
    fn of(ext: &rmcp::model::Extensions) -> Option<Self> {
        attached(ext)
    }
}

impl Caller {
    pub fn mcp(client: Option<String>) -> Self {
        Self {
            origin: "mcp",
            client,
            approval: None,
            key: None,
            parent: None,
            depth: 0,
            connection: None,
            server_name: None,
        }
    }

    fn server_name<'a>(&'a self, settings: &'a ProjectSettings) -> &'a str {
        server_name(settings, self.server_name.as_ref())
    }

    /// Whether the caller's credential would still be accepted.
    async fn still_allowed(&self) -> bool {
        match &self.connection {
            Some(c) => (c.still_allowed)().await,
            None => true,
        }
    }

    /// Whether the client can't get an answer any more.
    fn is_gone(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|c| c.gone.is_cancelled())
    }

    /// Whether the caller's access key (if any) allows `tool`.
    pub fn allows(&self, tool: &str) -> bool {
        self.key.as_ref().is_none_or(|k| k.allows(tool))
    }

    pub fn key_name(&self) -> Option<String> {
        self.key.as_ref().map(|k| k.name.clone())
    }

    pub fn console(user: Option<String>) -> Self {
        Self {
            origin: "console",
            client: user,
            approval: None,
            key: None,
            parent: None,
            depth: 0,
            connection: None,
            server_name: None,
        }
    }
}

/// Asks the client to approve a call; `None` if it couldn't be asked.
async fn ask_client(
    peer: &Peer<RoleServer>,
    server: &str,
    tool: &str,
    arguments: &Value,
) -> Option<rmcp::service::RequestHandle<RoleServer>> {
    let params = ElicitRequestParams::FormElicitationParams {
        meta: None,
        message: format!(
            "{server}: allow the tool `{tool}` to run with these arguments?\n{}\n\n\
             Accept to run it, decline to refuse.",
            serde_json::to_string_pretty(arguments).expect("JSON serializes")
        ),
        requested_schema: confirm_schema(),
    };
    match peer
        .send_cancellable_request(
            ServerRequest::ElicitRequest(ElicitRequest::new(params)),
            PeerRequestOptions::no_options(),
        )
        .await
    {
        Ok(h) => Some(h),
        Err(e) => {
            tracing::warn!(error = %e, "could not ask the client for approval");
            None
        }
    }
}

/// The record of how a wait ended, which is also logged.
fn approval_record(tool: &str, d: &approvals::Decision, started: Instant) -> ApprovalRecord {
    tracing::info!(
        tool = %tool,
        decision = d.decision.as_str(),
        by = d.by.as_deref().unwrap_or("-"),
        "approval"
    );
    ApprovalRecord {
        decision: d.decision,
        decided_by: d.by.clone(),
        wait_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    }
}

/// Schema for an approval prompt: nothing to fill in, the client's
/// Accept/Decline is the answer.
fn confirm_schema() -> ElicitationSchema {
    ElicitationSchema::builder()
        .title("Approve tool call")
        .build()
        .expect("a schema without required fields builds")
}

/// Appends to the call log unless the project turned it off. A failed
/// insert is logged, not surfaced: the call itself already happened.
pub async fn log_call(store: &TenantStore, settings: &ProjectSettings, entry: &CallEntry) {
    if settings.call_log_days == 0 {
        return;
    }
    if let Err(e) = store.append_call(entry).await {
        tracing::error!(error = %e, tool = %entry.tool_name, "could not write call log entry");
    }
}

/// Asks the executors' gate (hosted mode) to admit a call to `tool`; the
/// permit holds its concurrency slot until dropped. A refusal is logged as
/// a limited call. Always admitted without a gate (self-hosted). Call it
/// before [`run_tool`], which then applies the gate's ceilings.
pub async fn enter_gate(
    store: &TenantStore,
    exec: &Executors,
    tool: &ToolDef,
    args: &Map<String, Value>,
    settings: &ProjectSettings,
    caller: &Caller,
) -> Result<CallPermit, Refusal> {
    let Some(g) = &exec.gate else {
        return Ok(CallPermit::none());
    };
    match g.enter(tool.project_id, tool).await {
        Ok(p) => Ok(p),
        Err(r) => {
            let entry = CallEntry {
                id: Uuid::new_v4(),
                project_id: tool.project_id,
                ts: chrono::Utc::now(),
                tool_id: Some(tool.id),
                tool_name: tool.name.clone(),
                origin: caller.origin.to_owned(),
                client: caller.client.clone(),
                arguments: logged_arguments(args),
                status: CallStatus::Limited,
                duration_ms: 0,
                response_chars: r.text.chars().count() as u64,
                upstream_status: None,
                error: Some(logged_error(&r.text)),
                approval: caller.approval.clone(),
                api_key: caller.key_name(),
                parent_id: caller.parent,
                trace_id: forge_core::current_trace_id(),
            };
            log_call(store, settings, &entry).await;
            Err(r)
        }
    }
}

/// Runs a stored tool (enabled or not) and shapes its response with the
/// project's settings. Shared by MCP `tools/call` and the UI test console so
/// both report identical results. Every run goes to the call log; SQL writes
/// also go to the audit log.
pub async fn run_tool(
    store: &TenantStore,
    exec: &Executors,
    tool: &ToolDef,
    args: &Map<String, Value>,
    settings: &ProjectSettings,
    caller: &Caller,
) -> Result<ToolRun, StoreError> {
    let ts = chrono::Utc::now();
    let started = Instant::now();
    // Known up front: a chain's steps point at it.
    let id = Uuid::new_v4();
    // Boxed: the executor future is large, and nesting it again overflowed
    // debug-build stacks.
    let work = Box::pin(execute(store, exec, tool, args, settings, caller, id));
    let run = match exec.gate.as_ref().and_then(|g| g.clamp(tool.project_id)) {
        Some(limits) => forge_exec_http::with_call_limits(limits, work).await?,
        None => work.await?,
    };
    let entry = CallEntry {
        id,
        project_id: tool.project_id,
        ts,
        tool_id: Some(tool.id),
        tool_name: tool.name.clone(),
        origin: caller.origin.to_owned(),
        client: caller.client.clone(),
        arguments: logged_arguments(args),
        status: if run.is_error {
            CallStatus::Error
        } else {
            CallStatus::Ok
        },
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        response_chars: run.text.chars().count() as u64,
        upstream_status: match &run.outcome {
            RunOutcome::Http(Ok(o)) => Some(o.status),
            _ => None,
        },
        error: run.is_error.then(|| logged_error(&run.text)),
        approval: caller.approval.clone(),
        api_key: caller.key_name(),
        parent_id: caller.parent,
        trace_id: forge_core::current_trace_id(),
    };
    log_call(store, settings, &entry).await;
    Ok(run)
}

/// The values the server fills in for `params` with a `source` (the
/// tenant ID); empty when there are none. The inner `Err` is a message for
/// the caller, such as a tenant without an ID.
async fn sourced(
    store: &TenantStore,
    params: &[forge_core::SqlParam],
) -> Result<Result<Map<String, Value>, String>, StoreError> {
    if params.iter().all(|p| p.source.is_none()) {
        return Ok(Ok(Map::new()));
    }
    let tenant_id = store.external_ref().await?;
    Ok(forge_core::sourced_values(params, tenant_id.as_deref()))
}

async fn execute(
    store: &TenantStore,
    exec: &Executors,
    tool: &ToolDef,
    args: &Map<String, Value>,
    settings: &ProjectSettings,
    caller: &Caller,
    call_id: Uuid,
) -> Result<ToolRun, StoreError> {
    let origin = caller.origin;
    let spec = match &tool.kind {
        ToolKind::Chain(c) => {
            let env = chain::Env {
                store,
                exec,
                settings,
            };
            return chain::run(env, tool, c, args, caller, call_id).await;
        }
        ToolKind::Http(spec) => spec,
        ToolKind::Graphql(g) => {
            return run_graphql(store, exec, tool, g, args, settings, caller).await
        }
        ToolKind::Sql(spec) => {
            let conn = match store
                .get_connection(tool.project_id, spec.connection_id)
                .await
            {
                Ok(c) => match within_rights(c, matches!(spec.mode, SqlMode::RunSql)) {
                    Ok(c) => c,
                    Err(e) => return Ok(ToolRun::from_sql(Err(e), tool, settings)),
                },
                Err(StoreError::NotFound(_)) => {
                    let outcome = Err(SqlError::Config(format!(
                        "tool `{}` references a missing connection",
                        tool.name
                    )));
                    return Ok(ToolRun::from_sql(outcome, tool, settings));
                }
                Err(e) => return Err(e),
            };
            let server = match sourced(store, spec.params()).await? {
                Ok(v) => v,
                Err(msg) => {
                    return Ok(ToolRun::from_sql(
                        Err(SqlError::Config(msg)),
                        tool,
                        settings,
                    ))
                }
            };
            let run = exec.sql.run_with(&conn, spec, args, &server).await;
            let told = match &run.result {
                Err(e) => vague_error(exec, &conn, run.hidden, &tool.name, e).await,
                Ok(_) => None,
            };
            if let Some(a) = run.audit {
                record_audit(store, tool, &conn, origin, a, told).await;
            }
            return Ok(ToolRun::from_sql(run.result, tool, settings).telling(told));
        }
        ToolKind::Nosql(spec) => {
            let conn = match store
                .get_connection(tool.project_id, spec.connection_id)
                .await
            {
                Ok(c) => match within_rights(c, false) {
                    Ok(c) => c,
                    Err(e) => return Ok(ToolRun::from_nosql(Err(e), tool, settings)),
                },
                Err(StoreError::NotFound(_)) => {
                    let outcome = Err(SqlError::Config(format!(
                        "tool `{}` references a missing connection",
                        tool.name
                    )));
                    return Ok(ToolRun::from_nosql(outcome, tool, settings));
                }
                Err(e) => return Err(e),
            };
            let server = match sourced(store, &spec.params).await? {
                Ok(v) => v,
                Err(msg) => {
                    return Ok(ToolRun::from_nosql(
                        Err(SqlError::Config(msg)),
                        tool,
                        settings,
                    ))
                }
            };
            let run = exec.nosql.run_with(&conn, spec, args, &server).await;
            let told = match &run.result {
                Err(e) => vague_error(exec, &conn, run.hidden, &tool.name, e).await,
                Ok(_) => None,
            };
            if let Some(a) = run.audit {
                record_audit(store, tool, &conn, origin, a, told).await;
            }
            return Ok(ToolRun::from_nosql(run.result, tool, settings).telling(told));
        }
    };
    let auth = match spec.auth_ref {
        Some(id) => match store.get_auth_config(tool.project_id, id).await {
            Ok(a) => Some(a),
            Err(StoreError::NotFound(_)) => {
                let outcome = Err(ExecError::Config(format!(
                    "tool `{}` references a missing auth config",
                    tool.name
                )));
                return Ok(ToolRun::from_outcome(outcome, tool, settings));
            }
            Err(e) => return Err(e),
        },
        None => None,
    };
    let outcome = match auth.as_ref() {
        Some(a) if a.kind.is_oauth() => {
            let who = oauth::Who {
                person: caller_person(caller),
                tool: &tool.name,
            };
            oauth::execute(store, exec, spec, a, who, args).await
        }
        Some(a) if a.kind.needs_person() => match assertion(exec, a, tool, caller).await {
            Ok(jwt) => exec.http.execute_with_token(spec, a, &jwt, args).await,
            Err(e) => Err(e),
        },
        _ => exec.http.execute(spec, auth.as_ref(), args).await,
    };
    Ok(ToolRun::from_outcome(outcome, tool, settings))
}

/// What the caller is told instead of `e`, an error of `what` on `conn`, when
/// the connection's address isn't the caller's to know. The error, which the
/// executor has redacted, is logged then. Errors of a query itself are told.
/// `hidden` is whether it wasn't when the run read the address: the secret may
/// have been handed over since.
pub(crate) async fn vague_error(
    exec: &Executors,
    conn: &DbConnection,
    hidden: bool,
    what: &str,
    e: &SqlError,
) -> Option<&'static str> {
    let (SqlError::Config(m) | SqlError::Connect(m)) = e else {
        return None;
    };
    let ctx = forge_core::SecretCtx {
        project_id: conn.project_id,
    };
    if !hidden && !exec.http.secrets().hides_details(&ctx, &conn.dsn_ref).await {
        return None;
    }
    tracing::warn!(project = %conn.project_id, tool = what, error = %e, "can't use a database");
    Some(if m.contains(WAITING_ON_PROVIDER) {
        WAITING_ON_PROVIDER
    } else {
        "couldn't connect to the database"
    })
}

/// The person behind the call, if one signed in.
fn caller_person(caller: &Caller) -> Option<&Person> {
    caller.key.as_ref().and_then(|k| k.person.as_ref())
}

/// The caller's person, or the error for a call without one.
fn person<'a>(caller: &'a Caller, tool: &ToolDef) -> Result<&'a Person, ExecError> {
    caller
        .key
        .as_ref()
        .and_then(|k| k.person.as_ref())
        .ok_or_else(|| ExecError::Config(needs_person_error(&tool.name)))
}

/// A signed identity assertion for this call.
async fn assertion(
    exec: &Executors,
    cfg: &forge_core::AuthConfig,
    tool: &ToolDef,
    caller: &Caller,
) -> Result<String, ExecError> {
    let forge_core::AuthKind::IdentityAssertion {
        audience, ttl_secs, ..
    } = &cfg.kind
    else {
        return Err(ExecError::Config(format!(
            "auth config `{}` isn't an identity assertion",
            cfg.name
        )));
    };
    if exec.identity.is_none() {
        return Err(not_hosted());
    }
    let p = person(caller, tool)?;
    mint(exec, audience, *ttl_secs, p, &tool.name).await
}

fn not_hosted() -> ExecError {
    ExecError::Config("identity assertions are only available in hosted mode".into())
}

/// Signs an assertion naming `p` for `audience`.
pub(crate) async fn mint(
    exec: &Executors,
    audience: &str,
    ttl_secs: u32,
    p: &Person,
    tool: &str,
) -> Result<String, ExecError> {
    let signer = exec.identity.as_ref().ok_or_else(not_hosted)?;
    let claims = forge_core::AssertionClaims {
        audience: audience.to_owned(),
        ttl_secs,
        subject: p.subject.clone(),
        email: p.email.clone(),
        login: p.login().map(str::to_owned),
        tenant: p.tenant.clone(),
        tenant_id: p.tenant_id,
        project: p.project.clone(),
        tool: tool.to_owned(),
    };
    signer.assertion(&claims).await.map_err(|e| {
        tracing::error!(error = %e, "could not sign an identity assertion");
        ExecError::Config(fault::internal_message())
    })
}

/// Refuses database hosts that are, or resolve to, private or internal
/// addresses (and local sockets). Checked before each use; the driver
/// resolves again when it connects.
fn public_hosts_only() -> forge_core::HostCheck {
    Arc::new(|hosts: Vec<String>| {
        Box::pin(async move {
            use forge_exec_http::egress::is_forbidden;
            for host in hosts {
                if host.is_empty() || host.starts_with('/') || host.starts_with('@') {
                    return Err(
                        "destination not allowed: local sockets can't be reached from here".into(),
                    );
                }
                let refused = |ip: std::net::IpAddr| {
                    format!(
                        "destination not allowed: {host} is a private or internal address ({ip});                          this server blocks private-network egress"
                    )
                };
                if let Ok(ip) = host.parse::<std::net::IpAddr>() {
                    if is_forbidden(ip) {
                        return Err(refused(ip));
                    }
                    continue;
                }
                // A name that doesn't resolve fails in the driver.
                if let Ok(addrs) = tokio::net::lookup_host((host.as_str(), 0)).await {
                    for a in addrs {
                        if is_forbidden(a.ip()) {
                            return Err(refused(a.ip()));
                        }
                    }
                }
            }
            Ok(())
        })
    })
}

/// The connection as the running call may use it: its timeout lowered to
/// the call's limit, and read-only when the tenant may not write. An error
/// when the tenant may not use databases, or free SQL (`run_sql`), any more.
fn within_rights(mut conn: DbConnection, run_sql: bool) -> Result<DbConnection, SqlError> {
    let Some(l) = forge_exec_http::call_limits() else {
        return Ok(conn);
    };
    let refuse = |m: &str| Err(SqlError::Config(m.to_owned()));
    if !l.rights.db_connections {
        return refuse("database connections aren't enabled for this workspace");
    }
    if run_sql && !l.rights.run_sql {
        return refuse("the run_sql exploration tool isn't enabled for this workspace");
    }
    if !l.rights.curated_write {
        conn.access_mode = forge_core::AccessMode::ReadOnly;
    }
    conn.timeout_ms = conn.timeout_ms.min(l.max_timeout_ms);
    Ok(conn)
}

/// Records a database write in the audit log, with `told` for its error when
/// that is all the tenant may know. The write already happened; a failed
/// insert is logged, not turned into a tool error.
async fn record_audit(
    store: &TenantStore,
    tool: &ToolDef,
    conn: &DbConnection,
    origin: &str,
    a: forge_exec_sql::AuditDraft,
    told: Option<&str>,
) {
    let entry = AuditEntry {
        id: Uuid::new_v4(),
        project_id: tool.project_id,
        ts: chrono::Utc::now(),
        tool_id: Some(tool.id),
        tool_name: tool.name.clone(),
        connection_id: Some(conn.id),
        connection_name: conn.name.clone(),
        origin: origin.to_owned(),
        statement_class: a.class.as_str().to_owned(),
        sql: a.sql,
        params: a.params,
        rows_affected: a.rows_affected,
        outcome: a.outcome,
        error: told.map(str::to_owned).or(a.error),
    };
    if let Err(e) = store.append_audit(&entry).await {
        tracing::error!(error = %e, tool = %tool.name, "could not write audit entry");
    }
}

/// Runs a GraphQL tool: auth like HTTP tools (OAuth tokens refreshed and
/// retried once on 401), then `errors` become an error result and `data`
/// is what the agent sees (shaped like any response).
async fn run_graphql(
    store: &TenantStore,
    exec: &Executors,
    tool: &ToolDef,
    spec: &forge_core::GraphqlSpec,
    args: &Map<String, Value>,
    settings: &ProjectSettings,
    caller: &Caller,
) -> Result<ToolRun, StoreError> {
    use forge_exec_http::graphql::{read_response, GraphqlResult};
    let who = oauth::Who {
        person: caller_person(caller),
        tool: &tool.name,
    };
    let auth = match spec.auth_ref {
        Some(id) => match store.get_auth_config(tool.project_id, id).await {
            Ok(a) => Some(a),
            Err(StoreError::NotFound(_)) => {
                let outcome = Err(ExecError::Config(format!(
                    "tool `{}` references a missing auth config",
                    tool.name
                )));
                return Ok(ToolRun::from_outcome(outcome, tool, settings));
            }
            Err(e) => return Err(e),
        },
        None => None,
    };
    let outcome = match auth.as_ref().filter(|a| a.kind.is_oauth()) {
        Some(a) => {
            async {
                let token = oauth::access_token(store, exec, a, who, None).await?;
                let out = exec
                    .http
                    .execute_graphql(spec, Some(a), Some(&token), args)
                    .await?;
                if out.status != 401 {
                    return Ok(out);
                }
                let fresh = oauth::access_token(store, exec, a, who, Some(&token)).await?;
                exec.http
                    .execute_graphql(spec, Some(a), Some(&fresh), args)
                    .await
            }
            .await
        }
        None => match auth.as_ref().filter(|a| a.kind.needs_person()) {
            Some(a) => match assertion(exec, a, tool, caller).await {
                Ok(jwt) => {
                    exec.http
                        .execute_graphql(spec, Some(a), Some(&jwt), args)
                        .await
                }
                Err(e) => Err(e),
            },
            None => {
                exec.http
                    .execute_graphql(spec, auth.as_ref(), None, args)
                    .await
            }
        },
    };
    let out = match outcome {
        Ok(out) if out.is_success() => out,
        other => return Ok(ToolRun::from_outcome(other, tool, settings)),
    };
    Ok(match read_response(&out.body) {
        GraphqlResult::Data(data) => {
            let shaped = HttpOutcome {
                body: data,
                content_type: Some("application/json".into()),
                ..out
            };
            ToolRun::from_outcome(Ok(shaped), tool, settings)
        }
        GraphqlResult::Errors { messages, data } => {
            let mut text = format!(
                "The GraphQL API returned errors:\n{}",
                messages
                    .iter()
                    .map(|m| format!("- {m}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            if let Some(d) = data {
                let cut: String = d.chars().take(MAX_ERROR_BODY_CHARS).collect();
                text.push_str(&format!("\n\nPartial data:\n{cut}"));
            }
            ToolRun {
                outcome: RunOutcome::Http(Ok(out)),
                is_error: true,
                text,
                full_error: None,
                shaped: None,
            }
        }
        GraphqlResult::NotGraphql => ToolRun::from_outcome(Ok(out), tool, settings),
    })
}

/// What the agent gets of a successful response.
struct AgentText {
    text: String,
    /// Shaping changed the body (or reported a problem with it).
    changed: bool,
    /// Shaping timed out or was overloaded: the body was withheld and the
    /// call is reported as an error.
    withheld: bool,
}

/// jq, null stripping and the size cap, as configured for the project.
fn shaped_text(
    body: &str,
    content_type: Option<&str>,
    tool: &ToolDef,
    settings: &ProjectSettings,
) -> AgentText {
    let opts = ShapeOptions {
        strip_nulls: settings.strip_nulls,
        max_chars: settings.max_response_chars as usize,
    };
    let s = shape_body(body, content_type, tool.response_shape.as_deref(), &opts);
    AgentText {
        changed: s.transformed || s.truncated || s.shape_error.is_some(),
        withheld: s.withheld,
        text: s.text,
    }
}

fn invalid_args_text(errs: &forge_core::ValidationErrors) -> String {
    let lines: Vec<String> = errs
        .errors
        .iter()
        .map(|e| format!("- `{}`: {}", e.field, e.message))
        .collect();
    format!("Invalid arguments:\n{}", lines.join("\n"))
}

impl ToolRun {
    /// Tells the caller `told` instead of the error, if there is one.
    fn telling(mut self, told: Option<&str>) -> Self {
        if let Some(told) = told {
            self.full_error = Some(std::mem::replace(&mut self.text, told.to_owned()));
        }
        self
    }

    fn from_sql(
        outcome: Result<SqlOutcome, SqlError>,
        tool: &ToolDef,
        settings: &ProjectSettings,
    ) -> Self {
        let mut shaped = None;
        let (is_error, text) = match &outcome {
            Ok(out) => {
                let body = out.result_json().to_string();
                let a = shaped_text(&body, Some("application/json"), tool, settings);
                if a.changed {
                    shaped = Some(a.text.clone());
                }
                (a.withheld, a.text)
            }
            Err(SqlError::InvalidArgs(errs)) => (true, invalid_args_text(errs)),
            Err(SqlError::Rejected(m)) => (true, format!("Query rejected: {m}")),
            Err(SqlError::Config(m)) => (true, format!("Configuration error: {m}")),
            Err(SqlError::Connect(m)) => (true, format!("Database connection failed: {m}")),
            Err(SqlError::Timeout(ms)) => (
                true,
                format!(
                    "The query did not finish within {ms} ms. Try narrower arguments; \
                     an admin can raise the connection's timeout."
                ),
            ),
            Err(SqlError::Database(m)) => (true, format!("Database error: {m}")),
            Err(e @ SqlError::TooManyRows { .. }) => (
                true,
                format!("Not done: {e}. Narrow the WHERE clause, or check the count first with dry_run: true."),
            ),
        };
        Self {
            outcome: RunOutcome::Sql(outcome),
            is_error,
            text,
            full_error: None,
            shaped,
        }
    }

    fn from_nosql(
        outcome: Result<NosqlOutcome, SqlError>,
        tool: &ToolDef,
        settings: &ProjectSettings,
    ) -> Self {
        let mut shaped = None;
        let (is_error, text) = match &outcome {
            Ok(out) => {
                let body = out.result_json().to_string();
                let a = shaped_text(&body, Some("application/json"), tool, settings);
                if a.changed {
                    shaped = Some(a.text.clone());
                }
                (a.withheld, a.text)
            }
            Err(SqlError::InvalidArgs(errs)) => (true, invalid_args_text(errs)),
            Err(SqlError::Rejected(m)) => (true, format!("Request rejected: {m}")),
            Err(SqlError::Config(m)) => (true, format!("Configuration error: {m}")),
            Err(SqlError::Connect(m)) => (true, format!("Database connection failed: {m}")),
            Err(SqlError::Timeout(ms)) => (
                true,
                format!(
                    "The request did not finish within {ms} ms. Try narrower arguments; \
                     an admin can raise the connection's timeout."
                ),
            ),
            Err(SqlError::Database(m)) => (true, format!("Database error: {m}")),
            Err(e @ SqlError::TooManyRows { .. }) => (
                true,
                format!("Not done: {e}. Narrow the filter, or check the count first with dry_run: true."),
            ),
        };
        Self {
            outcome: RunOutcome::Nosql(outcome),
            is_error,
            text,
            full_error: None,
            shaped,
        }
    }

    fn from_outcome(
        outcome: Result<HttpOutcome, ExecError>,
        tool: &ToolDef,
        settings: &ProjectSettings,
    ) -> Self {
        let mut shaped = None;
        let (is_error, text) = match &outcome {
            Ok(out) if out.is_success() && !out.body.is_empty() => {
                let a = shaped_text(&out.body, out.content_type.as_deref(), tool, settings);
                let (mut text, changed) = (a.text, a.changed);
                if out.truncated && !a.withheld {
                    text.push_str(
                        "\n\n[The upstream body exceeded the download limit and was cut before shaping.]",
                    );
                }
                if changed {
                    shaped = Some(text.clone());
                }
                (a.withheld, text)
            }
            Ok(out) => outcome_text(out),
            Err(ExecError::InvalidArgs(errs)) => (true, invalid_args_text(errs)),
            Err(ExecError::Config(m)) => (true, format!("Configuration error: {m}")),
            Err(ExecError::Request(m)) => (true, format!("Request failed: {m}")),
            Err(e @ ExecError::WaitingOnProvider) => (true, e.to_string()),
        };
        Self {
            outcome: RunOutcome::Http(outcome),
            is_error,
            text,
            full_error: None,
            shaped,
        }
    }
}

fn internal(e: StoreError) -> ErrorData {
    tracing::error!(error = %e, "store error during MCP request");
    ErrorData::internal_error(fault::internal_message(), None)
}

/// Text for empty successes and upstream errors (shaping doesn't apply).
fn outcome_text(out: &HttpOutcome) -> (bool, String) {
    if out.is_success() {
        return (false, format!("HTTP {} (empty body)", out.status_line()));
    }
    let mut body: String = out.body.chars().take(MAX_ERROR_BODY_CHARS).collect();
    if body.len() < out.body.len() || out.truncated {
        body.push_str("\n[truncated]");
    }
    let detail = if body.is_empty() {
        "(empty body)".to_owned()
    } else {
        format!("Response body:\n{body}")
    };
    (
        true,
        format!(
            "Upstream returned HTTP {} for {} {}.\n{detail}",
            out.status_line(),
            out.method,
            out.url
        ),
    )
}

fn connection_of<'a>(
    t: &ToolDef,
    conns: &'a HashMap<Uuid, DbConnection>,
) -> Option<&'a DbConnection> {
    t.kind.connection_ref().and_then(|id| conns.get(&id))
}

/// What an agent is told about a SQL tool. Exploration tools always get a
/// description generated from the connection (driver, limits, allowlist,
/// masks), after the user's own text if any; curated queries use the user's
/// text, or a generated one when it's empty.
pub fn sql_tool_description(t: &ToolDef, spec: &SqlSpec, conn: Option<&DbConnection>) -> String {
    let user = t.description.trim();
    let db = conn.map_or_else(
        || "the configured database".to_owned(),
        |c| format!("the `{}` database ({})", c.name, driver_label(c)),
    );
    let writes = conn.is_some_and(|c| forge_exec_sql::tool_writes(spec, c));
    let write_note = conn.map_or_else(String::new, |c| {
        format!(
            "Changes data. Returns {{affected_rows, committed, dry_run}} (and any RETURNING rows). At most {} rows may \
             change per call; a larger change is undone. Pass dry_run: true to see the count without changing anything.",
            c.max_affected_rows
        )
    });
    let generated = match &spec.mode {
        SqlMode::Query { .. } if writes && !user.is_empty() => return format!("{user}\n\n{write_note}"),
        SqlMode::Query { .. } if !user.is_empty() => return user.to_owned(),
        SqlMode::Query { .. } if writes => format!("Runs a fixed statement on {db}. {write_note}"),
        SqlMode::Query { .. } => {
            format!("Runs a fixed read-only query on {db}. Returns {{columns, rows, truncated}}.")
        }
        SqlMode::ListTables => format!(
            "Lists the tables and views you can query in {db}. Returns {{columns: [schema, name, type], rows}}. \
             Then use describe_table to see a table's columns."
        ),
        SqlMode::DescribeTable => format!(
            "Shows the columns of one table in {db}: type, nullable, default, primary key, and whether its \
             values are masked."
        ),
        SqlMode::RunSql if writes => {
            let ddl = conn.is_some_and(|c| c.allow_ddl);
            let mut d = format!(
                "Runs one SQL statement on {db}: SELECT, INSERT, UPDATE or DELETE{}. UPDATE and DELETE need a WHERE \
                 clause; multiple statements, admin statements and system catalogs are refused. SELECT returns \
                 {{columns, rows, truncated}}. {write_note}",
                if ddl { ", or a schema change (CREATE, ALTER, DROP)" } else { "" }
            );
            if let Some(c) = conn {
                if c.table_allowlist.is_empty() {
                    d.push_str(" All non-system tables are available.");
                } else {
                    d.push_str(&format!(" Tables you may use: {}.", c.table_allowlist.join(", ")));
                }
                if !c.column_masks.is_empty() {
                    let masks: Vec<String> = c.column_masks.iter().map(|m| m.to_string()).collect();
                    d.push_str(&format!(
                        " Masked columns ({}) can't be used in statements.",
                        masks.join(", ")
                    ));
                }
            }
            d
        }
        SqlMode::RunSql => {
            let mut d = format!(
                "Runs one read-only SQL query on {db}. Only SELECT (or WITH … SELECT) is allowed; writes, \
                 multiple statements and system catalogs are refused. Returns {{columns, rows, truncated}}."
            );
            if let Some(c) = conn {
                d.push_str(&format!(
                    " At most {} rows; queries stop after {} s.",
                    c.row_limit,
                    f64::from(c.timeout_ms) / 1000.0
                ));
                if c.table_allowlist.is_empty() {
                    d.push_str(" All non-system tables are available.");
                } else {
                    d.push_str(&format!(" Tables you may read: {}.", c.table_allowlist.join(", ")));
                }
                if !c.column_masks.is_empty() {
                    let masks: Vec<String> = c.column_masks.iter().map(|m| m.to_string()).collect();
                    d.push_str(&format!(
                        " Masked columns ({}) can't be selected, filtered on or used in expressions; \
                         `SELECT *` shows them as [masked].",
                        masks.join(", ")
                    ));
                }
            }
            d
        }
    };
    if user.is_empty() {
        generated
    } else {
        format!("{user}\n\n{generated}")
    }
}

/// What an agent is told about a NoSQL tool: the user's text (or a
/// generated line), plus the write rules; exploration tools always describe
/// the connection (engine, operations, limits, allowed names, masks).
pub fn nosql_tool_description(
    t: &ToolDef,
    spec: &forge_core::NosqlSpec,
    conn: Option<&DbConnection>,
) -> String {
    let user = t.description.trim();
    let db = conn.map_or_else(
        || "the configured database".to_owned(),
        |c| format!("the `{}` database ({})", c.name, driver_label(c)),
    );
    let writes = conn.is_some_and(|c| forge_exec_nosql::tool_writes(spec, c));
    let write_note = conn.map_or_else(String::new, |c| {
        format!(
            "Changes data. Returns {{affected, committed, dry_run}}. At most {} items may change per call.              Pass dry_run: true to see the count without changing anything.",
            c.max_affected_rows
        )
    });
    let limits = conn.map_or_else(String::new, |c| {
        let allowed = if c.table_allowlist.is_empty() {
            "any non-system name".to_owned()
        } else {
            c.table_allowlist.join(", ")
        };
        let masks = if c.column_masks.is_empty() {
            String::new()
        } else {
            let m: Vec<String> = c.column_masks.iter().map(ToString::to_string).collect();
            format!(
                " Masked fields (shown as [masked], can't be queried): {}.",
                m.join(", ")
            )
        };
        format!(
            "Returns at most {} documents and stops after {} s. Allowed: {allowed}.{masks}",
            c.row_limit,
            c.timeout_ms / 1000
        )
    });
    let generated = match spec.operation.as_str() {
        forge_core::LIST_TARGETS => format!("Lists what can be queried in {db}. {limits}"),
        forge_core::DESCRIBE_TARGET => {
            format!("Describes one collection, table, index or key in {db}: fields, types and keys. {limits}")
        }
        forge_core::RUN_QUERY => {
            let ops: Vec<&str> = conn
                .map(|c| {
                    forge_core::nosql_operations(c.driver)
                        .iter()
                        .filter(|(_, class)| writes || *class == forge_core::OpClass::Read)
                        .map(|(n, _)| *n)
                        .collect()
                })
                .unwrap_or_default();
            let mut d = format!(
                "Runs one operation you write on {db}. Operations: {}. Pass the operation, the target and a JSON body. {limits}",
                ops.join(", ")
            );
            if writes {
                d.push(' ');
                d.push_str(&write_note);
            }
            d
        }
        _ if writes && !user.is_empty() => return format!("{user}\n\n{write_note}"),
        _ if !user.is_empty() => return user.to_owned(),
        op if writes => format!("Runs `{op}` on `{}` in {db}. {write_note}", spec.target),
        op => format!("Runs `{op}` on `{}` in {db}. {limits}", spec.target),
    };
    if user.is_empty() {
        generated
    } else {
        format!("{user}\n\n{generated}")
    }
}

/// What an agent is told about a chain: the user's text, or the steps.
fn chain_description(t: &ToolDef, c: &forge_core::ChainSpec) -> String {
    let user = t.description.trim();
    if !user.is_empty() {
        return user.to_owned();
    }
    let steps: Vec<&str> = c.steps.iter().map(|s| s.tool.as_str()).collect();
    format!(
        "Runs {} steps in order: {}.",
        steps.len(),
        steps.join(" → ")
    )
}

/// The MCP view of any tool; chains need the other tools to know whether
/// they write (annotations, `dry_run`).
pub fn mcp_tool(
    t: &ToolDef,
    tools: &HashMap<String, ToolDef>,
    conns: &HashMap<Uuid, DbConnection>,
) -> Tool {
    let ToolKind::Chain(c) = &t.kind else {
        return to_mcp_tool(t, connection_of(t, conns));
    };
    let writes = chain::tool_writes(t, tools, conns, 0);
    let schema = chain::input_for(t, c, tools, conns).schema;
    Tool::new(t.name.clone(), chain_description(t, c), schema).with_annotations(
        ToolAnnotations::new()
            .read_only(!writes)
            .destructive(writes)
            .open_world(true),
    )
}

fn driver_label(c: &DbConnection) -> &'static str {
    driver_name(c.driver)
}

pub(crate) fn driver_name(d: forge_core::Driver) -> &'static str {
    match d {
        forge_core::Driver::Postgres => "PostgreSQL",
        forge_core::Driver::Mysql => "MySQL",
        forge_core::Driver::Sqlite => "SQLite",
        forge_core::Driver::Duckdb => "DuckDB",
        forge_core::Driver::Mssql => "SQL Server",
        forge_core::Driver::Clickhouse => "ClickHouse",
        forge_core::Driver::Mongodb => "MongoDB",
        forge_core::Driver::Redis => "Redis",
        forge_core::Driver::Dynamodb => "DynamoDB",
        forge_core::Driver::Elasticsearch => "Elasticsearch",
    }
}

/// MCP view of a stored tool. Input schema is derived, never stored. SQL
/// tools need their connection to describe themselves fully.
pub fn to_mcp_tool(t: &ToolDef, conn: Option<&DbConnection>) -> Tool {
    let spec = match &t.kind {
        ToolKind::Http(spec) => spec,
        ToolKind::Graphql(g) => {
            let mutation = g.operation == forge_core::GraphqlOperation::Mutation;
            let description = if t.description.trim().is_empty() {
                format!(
                    "GraphQL {} {}",
                    g.operation.as_str(),
                    g.operation_name.as_deref().unwrap_or("")
                )
                .trim_end()
                .to_owned()
            } else {
                t.description.clone()
            };
            // Queries read; mutations may change or delete anything.
            let annotations = ToolAnnotations::new()
                .read_only(!mutation)
                .destructive(mutation)
                .open_world(true);
            return Tool::new(t.name.clone(), description, g.derive_input().schema)
                .with_annotations(annotations);
        }
        ToolKind::Chain(c) => {
            return Tool::new(
                t.name.clone(),
                chain_description(t, c),
                c.derive_input().schema,
            )
            .with_annotations(ToolAnnotations::new().open_world(true));
        }
        ToolKind::Nosql(spec) => {
            let description = nosql_tool_description(t, spec, conn);
            let writes = conn.is_some_and(|c| forge_exec_nosql::tool_writes(spec, c));
            let schema = match conn {
                Some(c) => forge_exec_nosql::tool_input(spec, c).schema,
                None => spec.derive_input().schema,
            };
            // Only the configured database is touched; writers are destructive.
            let annotations = ToolAnnotations::new()
                .read_only(!writes)
                .destructive(writes)
                .open_world(false);
            return Tool::new(t.name.clone(), description, schema).with_annotations(annotations);
        }
        ToolKind::Sql(spec) => {
            let description = sql_tool_description(t, spec, conn);
            let writes = conn.is_some_and(|c| forge_exec_sql::tool_writes(spec, c));
            let schema = match conn {
                Some(c) => forge_exec_sql::tool_input(spec, c).schema,
                None => spec.derive_input().schema,
            };
            // Only the configured database is touched; writers are destructive.
            let annotations = ToolAnnotations::new()
                .read_only(!writes)
                .destructive(writes)
                .open_world(false);
            return Tool::new(t.name.clone(), description, schema).with_annotations(annotations);
        }
    };
    let description = if t.description.trim().is_empty() {
        format!("{} {}", method_str(spec.method), spec.path_template)
    } else {
        t.description.clone()
    };
    let read_only = matches!(
        spec.method,
        HttpMethod::Get | HttpMethod::Head | HttpMethod::Options
    );
    let mut annotations = ToolAnnotations::new().read_only(read_only).open_world(true);
    if spec.method == HttpMethod::Delete {
        annotations = annotations.destructive(true);
    }
    Tool::new(t.name.clone(), description, spec.derive_input().schema).with_annotations(annotations)
}

fn method_str(m: HttpMethod) -> &'static str {
    match m {
        HttpMethod::Get => "GET",
        HttpMethod::Post => "POST",
        HttpMethod::Put => "PUT",
        HttpMethod::Patch => "PATCH",
        HttpMethod::Delete => "DELETE",
        HttpMethod::Head => "HEAD",
        HttpMethod::Options => "OPTIONS",
    }
}

/// What `initialize` and `discover` report for a project: the defaults, with
/// the project's server name and agent instructions when set.
fn info_for(settings: &ProjectSettings, install: Option<&ServerName>) -> ServerConfig {
    let mut info = default_info().with_server_info(Implementation::new(
        server_name(settings, install),
        env!("CARGO_PKG_VERSION"),
    ));
    if let Some(i) = settings.branding().1 {
        info = info.with_instructions(i);
    }
    info
}

fn default_info() -> ServerConfig {
    ServerConfig::new(
        ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .enable_resources()
            .enable_resources_list_changed()
            .enable_prompts()
            .enable_prompts_list_changed()
            .build(),
    )
    .with_server_info(Implementation::new(DEFAULT_NAME, env!("CARGO_PKG_VERSION")))
}

impl ForgeMcp {
    /// The project's branding; the defaults if its settings can't be read,
    /// so a settings problem never blocks connecting.
    async fn branded_info(&self, context: &RequestContext<RoleServer>) -> ServerConfig {
        let settings = self.settings().await.unwrap_or_default();
        info_for(&settings, attached(&context.extensions).as_ref())
    }
}

/// The reference of the HTTP request behind an MCP request, else a new one
/// (stdio).
fn request_ref(context: &RequestContext<RoleServer>) -> fault::ErrorRef {
    attached(&context.extensions).unwrap_or_else(fault::ErrorRef::new)
}

/// The tenant and project an MCP request is for, by the names people know
/// (hosted mode); the server attaches it to the HTTP request.
#[derive(Debug, Clone)]
pub struct LogNames {
    pub tenant: String,
    pub project: String,
}

/// Names the request in the log lines written while it is worked out. A
/// session runs its requests in tasks outside the HTTP request's own span.
fn name_request(
    span: tracing::Span,
    context: &RequestContext<RoleServer>,
    r: &fault::ErrorRef,
) -> tracing::Span {
    span.record("reference", tracing::field::display(r));
    if let Some(n) = attached::<LogNames>(&context.extensions) {
        span.record("tenant", n.tenant);
        span.record("project", n.project);
    }
    span
}

/// Answers an MCP request with an error if working it out crashes; without
/// an answer the client would wait until it gives up.
async fn answered<T>(
    method: &'static str,
    context: &RequestContext<RoleServer>,
    f: impl std::future::Future<Output = Result<T, ErrorData>>,
) -> Result<T, ErrorData> {
    use tracing::field::Empty;
    use tracing::Instrument as _;
    let r = request_ref(context);
    let span = tracing::error_span!(
        "mcp.answer",
        method,
        reference = Empty,
        tenant = Empty,
        project = Empty
    );
    let span = name_request(span, context, &r);
    let f = Box::pin(f);
    let run = async {
        fault::catch(f).await.unwrap_or_else(|fault::Crashed| {
            Err(ErrorData::internal_error(fault::internal_message(), None))
        })
    };
    fault::with_ref(r, run.instrument(span)).await
}

impl ForgeMcp {
    async fn call_tool_traced(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // Stateless (2026-07-28) clients send their identity per request;
        // initialize-based sessions sent it once.
        let client = context
            .meta
            .client_info()
            .or_else(|| context.peer.peer_info().map(|i| i.client_info.clone()))
            .map(|c| format!("{} {}", c.name, c.version));
        let mut caller = Caller::mcp(client);
        caller.key = KeyScope::of(&context.extensions);
        caller.connection = attached(&context.extensions);
        caller.server_name = attached(&context.extensions);
        let (peer, ct) = (&context.peer, &context.ct);
        let args = request.arguments.unwrap_or_default();
        let settings = self.settings().await?;
        let name: &str = request.name.as_ref();
        let res = if settings.tool_search && name == SEARCH_TOOL {
            self.search(&args, &settings, caller.key.as_ref()).await
        } else if settings.tool_search && name == CALL_TOOL {
            match args.get("name").and_then(Value::as_str) {
                None => Ok(result(
                    true,
                    "Invalid arguments:\n- `name`: required argument is missing".into(),
                )),
                Some(SEARCH_TOOL | CALL_TOOL) => {
                    Ok(result(true, "call_tool can't call the meta-tools".into()))
                }
                Some(inner) => match args.get("arguments") {
                    None | Some(Value::Null) => {
                        self.call_named(inner, &Map::new(), &settings, &caller, peer, ct)
                            .await
                    }
                    Some(Value::Object(m)) => {
                        self.call_named(inner, m, &settings, &caller, peer, ct)
                            .await
                    }
                    Some(_) => Ok(result(
                        true,
                        "Invalid arguments:\n- `arguments`: expected object".into(),
                    )),
                },
            }
        } else {
            self.call_named(name, &args, &settings, &caller, peer, ct)
                .await
        };
        res.map(Into::into)
    }
}

impl ServerHandler for ForgeMcp {
    /// The defaults. rmcp calls this synchronously in places, so per-project
    /// branding is applied in `initialize` and `discover` instead.
    fn get_info(&self) -> ServerConfig {
        default_info()
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        answered("initialize", &context, async {
            context.peer.set_peer_info(request.clone());
            let mut result = self.negotiate_initialize(&request)?;
            let branded = self.branded_info(&context).await;
            result.server_info = branded.server_info;
            result.instructions = branded.instructions;
            Ok(result)
        })
        .await
    }

    async fn discover(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<DiscoverResult, ErrorData> {
        answered("server/discover", &context, async {
            Ok(DiscoverResult::from_server_info(
                self.supported_protocol_versions().into_owned(),
                self.branded_info(&context).await,
            ))
        })
        .await
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        answered("tools/list", &context, async {
            let key = KeyScope::of(&context.extensions);
            let settings = self.settings().await?;
            if settings.tool_search {
                return Ok(ListToolsResult::with_all_items(search_tool_defs()));
            }
            let tools = self.exposed_tools(&settings, key.as_ref()).await?;
            let conns = self.connections().await?;
            let by_name = self.tools_by_name().await?;
            Ok(ListToolsResult::with_all_items(
                tools
                    .iter()
                    .map(|t| mcp_tool(t, &by_name, &conns))
                    .collect(),
            ))
        })
        .await
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        use tracing::Instrument as _;
        let r = request_ref(&context);
        let span = tracing::error_span!(
            "mcp.tool_call",
            "mcp.tool" = %request.name,
            "project.id" = %self.project_id,
            reference = tracing::field::Empty,
            tenant = tracing::field::Empty,
            project = tracing::field::Empty,
        );
        let span = name_request(span, &context, &r);
        let work = Box::pin(self.call_tool_traced(request, context));
        let run = async move {
            match fault::catch(work).await {
                Ok(answer) => answer,
                Err(fault::Crashed) => Ok(result(true, fault::internal_message()).into()),
            }
        };
        fault::with_ref(r, run.instrument(span)).await
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        answered("resources/list", &context, async {
            let settings = self.settings().await?;
            let items = context::list_resources(&self.store, self.project_id, &settings)
                .await
                .map_err(internal)?;
            Ok(ListResourcesResult::with_all_items(items))
        })
        .await
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        answered("resources/read", &context, async {
            let settings = self.settings().await?;
            match context::read_resource(
                &self.store,
                &self.exec,
                self.project_id,
                &settings,
                &request.uri,
                false,
            )
            .await
            .map_err(internal)?
            {
                context::Read::Found { text, mime } => {
                    Ok(ReadResourceResult::new(vec![ResourceContents::text(
                        text,
                        request.uri.clone(),
                    )
                    .with_mime_type(mime)])
                    .into())
                }
                context::Read::NotFound => Err(ErrorData::resource_not_found(
                    format!("no resource `{}`", request.uri),
                    None,
                )),
            }
        })
        .await
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        answered("prompts/list", &context, async {
            let items = context::list_prompts(&self.store, self.project_id)
                .await
                .map_err(internal)?;
            Ok(ListPromptsResult::with_all_items(items))
        })
        .await
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        answered("prompts/get", &context, async {
            let prompt = self
                .store
                .list_prompts(self.project_id)
                .await
                .map_err(internal)?
                .into_iter()
                .find(|p| p.name == request.name)
                .ok_or_else(|| {
                    ErrorData::invalid_params(format!("no prompt `{}`", request.name), None)
                })?;
            let args = request.arguments.unwrap_or_default();
            let text = prompt
                .render(&args)
                .map_err(|e| ErrorData::invalid_params(e, None))?;
            let mut r = GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)]);
            if !prompt.description.is_empty() {
                r = r.with_description(prompt.description.clone());
            }
            Ok(r.into())
        })
        .await
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        let peer = context.peer.clone();
        let mut rx = self.changes.subscribe();
        let project_id = self.project_id;
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    msg = rx.recv() => match msg {
                        Ok(id) if id != project_id => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                        _ => {
                            // Tools, resources and prompts all hang off the project.
                            if peer.notify_tool_list_changed().await.is_err()
                                || peer.notify_resource_list_changed().await.is_err()
                                || peer.notify_prompt_list_changed().await.is_err()
                            {
                                break;
                            }
                        }
                    },
                    _ = tick.tick() => {
                        if peer.is_transport_closed() {
                            break;
                        }
                    }
                }
            }
        });
    }

    fn accepted_subscription_filter(
        &self,
        _requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(
            SubscriptionFilter::builder()
                .tools_list_changed()
                .resources_list_changed()
                .prompts_list_changed()
                .build(),
        )
    }

    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        let mut rx = self.changes.subscribe();
        loop {
            tokio::select! {
                () = context.cancelled() => return Ok(()),
                msg = rx.recv() => match msg {
                    Ok(id) if id != self.project_id => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        context.cancelled().await;
                        return Ok(());
                    }
                    _ => {
                        let sink = context.sink();
                        if sink.notify_tool_list_changed().await.is_err()
                            || sink.notify_resource_list_changed().await.is_err()
                            || sink.notify_prompt_list_changed().await.is_err()
                        {
                            return Ok(());
                        }
                    }
                },
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StdioError {
    #[error("project `{0}` not found")]
    UnknownProject(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("MCP stdio transport failed: {0}")]
    Transport(String),
}

/// Serves `slug`'s tools over stdin/stdout until the client disconnects.
///
/// Edits made by another process (e.g. `mcp-forge serve`) are detected by
/// polling the store every `poll` and announced as list changes.
pub async fn serve_stdio(
    store: Store,
    mut exec: Executors,
    slug: &str,
    poll: Duration,
) -> Result<(), StdioError> {
    let store = store.local();
    let project = match store.get_project_by_slug(slug).await {
        Ok(p) => p,
        Err(StoreError::NotFound(_)) => return Err(StdioError::UnknownProject(slug.into())),
        Err(e) => return Err(e.into()),
    };
    let changes = ChangeBus::new();
    tokio::spawn(watch_store(
        store.clone(),
        project.id,
        changes.clone(),
        poll,
    ));
    // No web UI in this process: approvals can only come from the client.
    exec.approvals = approvals::Approvals::without_ui();
    let handler = ForgeMcp::new(store, project.id, exec, changes);
    tracing::info!(project = slug, "serving MCP over stdio");
    let running = handler
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|e| StdioError::Transport(e.to_string()))?;
    running
        .waiting()
        .await
        .map_err(|e| StdioError::Transport(e.to_string()))?;
    Ok(())
}

/// Publishes a change whenever the project fingerprint changes (tools,
/// settings, auth configs, connections, resources, prompts, specs).
pub async fn watch_store(
    store: TenantStore,
    project_id: Uuid,
    changes: ChangeBus,
    every: Duration,
) {
    let mut last = store.project_fingerprint(project_id).await.ok();
    let mut tick = tokio::time::interval(every);
    loop {
        tick.tick().await;
        match store.project_fingerprint(project_id).await {
            Ok(fp) if last.as_ref() != Some(&fp) => {
                last = Some(fp);
                changes.notify(project_id);
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "tool change poll failed"),
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/lib.rs"]
mod tests;
