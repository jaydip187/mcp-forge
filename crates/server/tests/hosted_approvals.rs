//! Hosted mode: calls to tools that need approval wait until a person
//! answers, on a page or in the caller's own client.

mod hosted_common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use forge_core::{ApprovalDecision, ProjectInput, ToolInput};
use forge_store::{pg_test, CallFilter, NewPendingApproval, TenantStore, WaitingApproval};
use hosted_common::{Hosted, BASE};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ElicitRequestParams,
    ElicitResult, ElicitationAction, ErrorData, Implementation,
};
use rmcp::service::{RequestContext, RoleClient};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientHandler, ServiceExt};
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use uuid::Uuid;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const NAME: &str = env!("CARGO_CRATE_NAME");

/// A client that can't show prompts.
#[derive(Clone)]
struct Plain;
impl ClientHandler for Plain {}

/// A client that shows prompts.
#[derive(Clone)]
struct Asking {
    answer: Answer,
    asked: Arc<AtomicUsize>,
}

#[derive(Clone)]
enum Answer {
    Say(ElicitationAction),
    Never,
    Break,
}

fn asking(answer: Answer) -> Asking {
    Asking {
        answer,
        asked: Arc::default(),
    }
}

impl ClientHandler for Asking {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::builder().enable_elicitation().build(),
            Implementation::new("asking-client", "1.0"),
        )
    }

    async fn create_elicitation(
        &self,
        _request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        match &self.answer {
            Answer::Say(a) => Ok(ElicitResult::new(a.clone())),
            Answer::Never => std::future::pending().await,
            Answer::Break => Err(ErrorData::internal_error("no window", None)),
        }
    }
}

struct Fixture {
    h: Hosted,
    slug: String,
    ts: TenantStore,
    project: Uuid,
    tool: Uuid,
    key: String,
    upstream: MockServer,
}

impl Fixture {
    /// A tenant with project `orders`, whose tool `refund` needs approval,
    /// and an ownerless access key.
    async fn start() -> Option<Self> {
        let h = Hosted::start(NAME, true).await?;
        let slug = format!("t{}", &Uuid::new_v4().simple().to_string()[..10]);
        let (wrapped, kek) = h.state.deks.new_wrapped_key().await.unwrap();
        let t = h
            .state
            .store
            .operator()
            .create_tenant(
                &forge_store::NewTenant {
                    slug: slug.clone(),
                    name: slug.clone(),
                    external_ref: None,
                    policy: Default::default(),
                    subdomain_enabled: true,
                    inbound_choice: forge_core::InboundChoice::all_on(),
                },
                &wrapped,
                &kek,
            )
            .await
            .unwrap();
        h.allow_keys(&slug).await;
        let upstream = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "refunded": 42 })))
            .mount(&upstream)
            .await;
        let ts = h.state.store.tenant(t.id);
        let project = ts
            .create_project(&ProjectInput {
                name: "Orders".into(),
                slug: Some("orders".into()),
            })
            .await
            .unwrap()
            .id;
        let input: ToolInput = serde_json::from_value(json!({
            "name": "refund", "description": "Refunds an order", "require_approval": true,
            "kind": {
                "type": "http", "method": "POST", "base_url": upstream.uri(), "path_template": "/refunds",
                "params": [
                    { "name": "order", "location": "body", "schema": { "type": "integer" } },
                    { "name": "password", "location": "body", "schema": { "type": "string" } }
                ]
            }
        }))
        .unwrap();
        let tool = ts.create_tool(project, &input).await.unwrap().id;
        let key = h.legacy_key(&slug, "orders").await;
        Some(Self {
            h,
            slug,
            ts,
            project,
            tool,
            key,
            upstream,
        })
    }

    async fn connect<C: ClientHandler>(
        &self,
        client: C,
    ) -> rmcp::service::RunningService<RoleClient, C> {
        let host = format!("{}.{BASE}", self.slug);
        let config =
            StreamableHttpClientTransportConfig::with_uri(self.h.url(&host, "/mcp/orders"))
                .auth_header(&self.key);
        client
            .serve(StreamableHttpClientTransport::with_client(
                self.h.http(&host),
                config,
            ))
            .await
            .unwrap()
    }

    /// Calls `refund` in the background.
    async fn call<C: ClientHandler>(&self, client: C) -> JoinHandle<CallToolResult> {
        let c = self.connect(client).await;
        tokio::spawn(async move { c.call_tool(refund()).await.unwrap() })
    }

    /// Waits until one call is listed.
    async fn waiting(&self) -> WaitingApproval {
        for _ in 0..100 {
            if let Some(a) = self.ts.list_approvals(None).await.unwrap().pop() {
                return a;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no call is waiting");
    }

    /// Waits until no call is listed.
    async fn nothing_waiting(&self) {
        for _ in 0..100 {
            if self.ts.list_approvals(None).await.unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("a call is still waiting");
    }

    async fn decide(&self, id: Uuid, d: ApprovalDecision) -> bool {
        self.ts
            .decide_approval(id, d, "ann@acme.test")
            .await
            .unwrap()
    }

    async fn timeout(&self, secs: u32) {
        let mut st = self.ts.get_project(self.project).await.unwrap().settings;
        st.approval_timeout_secs = secs;
        self.ts
            .update_project_settings(self.project, &st)
            .await
            .unwrap();
        self.h.state.changes.notify(self.project);
    }

    async fn hits(&self) -> usize {
        self.upstream.received_requests().await.unwrap().len()
    }

    async fn last_call(&self) -> Value {
        let filter = CallFilter {
            tool: None,
            status: None,
            origin: None,
            since: None,
            before: None,
        };
        // The log is written in batches.
        for _ in 0..100 {
            let calls = self.ts.list_calls(self.project, &filter, 1).await.unwrap();
            if let Some(c) = calls.first() {
                return json!(c);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no call was logged");
    }
}

fn refund() -> CallToolRequestParams {
    let args = json!({ "order": 42, "password": "hunter2-very-secret" });
    CallToolRequestParams::new("refund").with_arguments(args.as_object().unwrap().clone())
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect()
}

async fn answer(call: JoinHandle<CallToolResult>) -> (bool, String) {
    let r = tokio::time::timeout(Duration::from_secs(20), call)
        .await
        .expect("the caller got no answer")
        .unwrap();
    (r.is_error == Some(true), text(&r))
}

#[tokio::test]
async fn approved_call_returns_its_result() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    // The client can't prompt: the call still waits, for the page.
    let call = f.call(Plain).await;
    let w = f.waiting().await;
    assert_eq!((w.project_id, w.tool_id), (f.project, f.tool));
    assert_eq!((&*w.tool_name, &*w.project_slug), ("refund", "orders"));
    assert_eq!(w.asked_by, "agent (access key)");
    assert_eq!((w.identity, w.asked_client), (None, false));
    assert_eq!((w.expires_at - w.created_at).num_seconds(), 300);
    assert_eq!(f.hits().await, 0, "nothing runs while waiting");

    assert!(f.decide(w.id, ApprovalDecision::Approved).await);
    let (is_error, text) = answer(call).await;
    assert!(!is_error, "{text}");
    assert!(text.contains("refunded"), "{text}");
    assert_eq!(f.hits().await, 1);
    let logged = f.last_call().await;
    assert_eq!(logged["status"], "ok");
    assert_eq!(logged["approval"]["decision"], "approved");
    assert_eq!(logged["approval"]["decided_by"], "ann@acme.test");
}

#[tokio::test]
async fn denied_call_never_runs() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let call = f.call(Plain).await;
    let w = f.waiting().await;
    assert!(f.decide(w.id, ApprovalDecision::Denied).await);
    let (is_error, text) = answer(call).await;
    assert!(is_error);
    assert!(text.contains("ann@acme.test denied this call"), "{text}");
    assert_eq!(f.hits().await, 0);
    let logged = f.last_call().await;
    assert_eq!(logged["status"], "not_approved");
    assert_eq!(logged["approval"]["decision"], "denied");
}

#[tokio::test]
async fn timeout_never_runs() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    f.timeout(10).await;
    let call = f.call(Plain).await;
    let w = f.waiting().await;
    let (is_error, text) = answer(call).await;
    assert!(is_error);
    assert_eq!(
        text,
        "Not run: this tool needs a person's approval and nobody answered within 10 seconds. \
         Ask the user to have it approved on the workspace's Approvals page (by them, or by an \
         administrator of the workspace) and then try again."
    );
    assert!(!f.decide(w.id, ApprovalDecision::Approved).await);
    assert_eq!(f.hits().await, 0);
}

#[tokio::test]
async fn disconnect_removes_the_call() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    // The caller cancels its request, as clients do at their own timeout.
    let c = f.connect(Plain).await;
    let sent = c
        .send_cancellable_request(
            rmcp::model::ClientRequest::CallToolRequest(
                rmcp::model::CallToolRequest::new(refund()),
            ),
            rmcp::service::PeerRequestOptions::no_options(),
        )
        .await
        .unwrap();
    let w = f.waiting().await;
    sent.cancel(Some("timed out".into())).await.unwrap();
    f.nothing_waiting().await;
    assert!(!f.decide(w.id, ApprovalDecision::Approved).await);

    // The caller goes away altogether.
    let c = Arc::new(f.connect(Plain).await);
    let c2 = c.clone();
    let call = tokio::spawn(async move { c2.call_tool(refund()).await.is_ok() });
    let w = f.waiting().await;
    c.cancellation_token().cancel();
    let _ = call.await;
    f.nothing_waiting().await;
    assert!(!f.decide(w.id, ApprovalDecision::Approved).await);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(f.hits().await, 0);
}

#[tokio::test]
async fn answer_through_a_second_server() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    // Nothing in common with the first server but the database.
    let other = forge_store::Store::open_pg(
        &pg_test::url_for(NAME, "forge_app").unwrap(),
        &pg_test::url_for(NAME, "forge_operator").unwrap(),
    )
    .await
    .unwrap()
    .tenant(f.ts.tenant());
    let call = f.call(Plain).await;
    f.waiting().await;
    let w = other.list_approvals(None).await.unwrap().remove(0);
    assert!(other
        .decide_approval(w.id, ApprovalDecision::Approved, "bob")
        .await
        .unwrap());
    let (is_error, text) = answer(call).await;
    assert!(!is_error, "{text}");
    assert_eq!(f.hits().await, 1);
}

#[tokio::test]
async fn stopped_server_call_disappears() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let _call = f.call(Plain).await;
    let w = f.waiting().await;
    // A long wait keeps saying it is there (the listing drops silent calls).
    tokio::time::sleep(Duration::from_secs(17)).await;
    assert_eq!(f.waiting().await.id, w.id);
    f.h.state.shutdown.cancel();
    f.h.state.exec.approvals.cancel_all();
    f.nothing_waiting().await;
    assert!(!f.decide(w.id, ApprovalDecision::Approved).await);
    assert_eq!(f.hits().await, 0);
}

#[tokio::test]
async fn changed_tool_is_not_run() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    for change in ["edited", "turned off", "deleted"] {
        let call = f.call(Plain).await;
        let w = f.waiting().await;
        // Written past this server's cache, as another server would.
        let mut input = f.ts.get_tool(f.project, f.tool).await.unwrap().input();
        match change {
            "edited" => input.description = "Refunds two orders".into(),
            "turned off" => input.enabled = false,
            _ => {}
        }
        if change == "deleted" {
            f.ts.delete_tool(f.project, f.tool).await.unwrap();
        } else {
            f.ts.update_tool(f.project, f.tool, &input).await.unwrap();
        }
        assert!(f.decide(w.id, ApprovalDecision::Approved).await);
        let (is_error, text) = answer(call).await;
        assert!(is_error, "{change}");
        assert_eq!(
            text, "Not run: this tool changed while the call was waiting. Call it again.",
            "{change}"
        );
        assert_eq!(f.hits().await, 0, "{change}");
        if change == "turned off" {
            input.enabled = true;
            f.ts.update_tool(f.project, f.tool, &input).await.unwrap();
            f.h.state.changes.notify(f.project);
        }
    }
}

#[tokio::test]
async fn database_failure_never_runs() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    f.timeout(10).await;
    let call = f.call(Plain).await;
    let w = f.waiting().await;
    // Approved, but the server can't reach the database any more.
    let other = forge_store::Store::open_pg(
        &pg_test::url_for(NAME, "forge_app").unwrap(),
        &pg_test::url_for(NAME, "forge_operator").unwrap(),
    )
    .await
    .unwrap()
    .tenant(f.ts.tenant());
    pg_test::app_pool(&f.h.state.store).close().await;
    assert!(other
        .decide_approval(w.id, ApprovalDecision::Approved, "bob")
        .await
        .unwrap());
    let (is_error, _) = answer(call).await;
    assert!(is_error);
    assert_eq!(f.hits().await, 0);
}

#[tokio::test]
async fn prompt_and_page_first_wins() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    // The page answers while the prompt is open.
    let client = asking(Answer::Never);
    let asked = client.asked.clone();
    let call = f.call(client).await;
    let w = f.waiting().await;
    assert!(w.asked_client);
    assert!(f.decide(w.id, ApprovalDecision::Approved).await);
    let (is_error, text) = answer(call).await;
    assert!(!is_error, "{text}");
    assert_eq!((asked.load(Ordering::SeqCst), f.hits().await), (1, 1));

    // The prompt answers first; the page has nothing left.
    let (is_error, text) =
        answer(f.call(asking(Answer::Say(ElicitationAction::Accept))).await).await;
    assert!(!is_error, "{text}");
    assert_eq!(f.hits().await, 2);
    f.nothing_waiting().await;
    let (is_error, text) = answer(
        f.call(asking(Answer::Say(ElicitationAction::Decline)))
            .await,
    )
    .await;
    assert!(is_error);
    assert!(text.contains("denied this call"), "{text}");
    assert_eq!(f.hits().await, 2);
    f.nothing_waiting().await;
}

#[tokio::test]
async fn failed_prompt_keeps_waiting() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let client = asking(Answer::Break);
    let asked = client.asked.clone();
    let call = f.call(client).await;
    let w = f.waiting().await;
    for _ in 0..100 {
        if asked.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(f.waiting().await.id, w.id);
    assert!(f.decide(w.id, ApprovalDecision::Approved).await);
    let (is_error, text) = answer(call).await;
    assert!(!is_error, "{text}");
}

#[tokio::test]
async fn secret_arguments_are_not_stored() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let call = f.call(Plain).await;
    let w = f.waiting().await;
    let row: String = sqlx::query_scalar("SELECT a::text FROM pending_approvals a WHERE id = $1")
        .bind(w.id.to_string())
        .fetch_one(pg_test::operator_pool(&f.h.state.store))
        .await
        .unwrap();
    assert!(!row.contains("hunter2"), "{row}");
    assert_eq!(w.arguments["order"], 42);
    assert!(f.decide(w.id, ApprovalDecision::Approved).await);
    answer(call).await;
    // The call itself ran with the real value.
    let sent = f.upstream.received_requests().await.unwrap().remove(0);
    assert!(String::from_utf8_lossy(&sent.body).contains("hunter2-very-secret"));
}

#[tokio::test]
async fn too_many_waiting_is_refused_clearly() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    for _ in 0..forge_store::MAX_PENDING_APPROVALS {
        f.ts.open_approval(&NewPendingApproval {
            id: Uuid::new_v4(),
            project_id: f.project,
            tool_id: f.tool,
            tool_name: "refund".into(),
            client: None,
            asked_by: "x".into(),
            identity: None,
            arguments: json!({}),
            asked_client: false,
            timeout: Duration::from_secs(300),
        })
        .await
        .unwrap();
    }
    let (is_error, text) = answer(f.call(Plain).await).await;
    assert!(is_error);
    assert_eq!(
        text,
        "Not run: this tool needs a person's approval, and 100 calls are already waiting for \
         approval in this workspace. Try again when some have been answered."
    );
    assert_eq!(f.hits().await, 0);
}
