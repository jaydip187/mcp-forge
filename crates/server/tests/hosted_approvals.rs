//! Hosted mode: calls to tools that need approval wait until a person
//! answers, on a page or in the caller's own client.

mod hosted_common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use forge_core::{ApprovalDecision, ProjectInput, ToolInput};
use forge_store::{pg_test, CallFilter, NewPendingApproval, TenantStore, WaitingApproval};
use hosted_common::browser::Browser;
use hosted_common::{Hosted, BASE};
use mcp_forge::hosted::approvals::PgApprovals;
use mcp_forge::hosted::home::ensure_home;
use reqwest::Method;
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

/// All tests share one My projects tenant: one test at a time uses it.
static HOME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

struct Person {
    b: Browser,
    csrf: String,
    member: String,
    email: String,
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
        self.connect_with(client, &self.key).await
    }

    async fn connect_with<C: ClientHandler>(
        &self,
        client: C,
        key: &str,
    ) -> rmcp::service::RunningService<RoleClient, C> {
        let host = format!("{BASE}/t/{}", self.slug);
        let config =
            StreamableHttpClientTransportConfig::with_uri(self.h.url(&host, "/mcp/orders"))
                .auth_header(key);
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

    async fn call_with(&self, key: &str) -> JoinHandle<CallToolResult> {
        let c = self.connect_with(Plain, key).await;
        tokio::spawn(async move { c.call_tool(refund()).await.unwrap() })
    }

    fn api(&self, path: &str) -> String {
        format!("https://{BASE}/t/{}/portal/api{path}", self.slug)
    }

    /// Someone signed in to the portal.
    async fn person(&self, role: &str) -> Person {
        let subject = format!("sub{}", &Uuid::new_v4().simple().to_string()[..10]);
        let email = format!("{subject}@acme.test");
        let link = self
            .h
            .ok(
                Method::POST,
                &format!("/tenants/{}/embed-sessions", self.slug),
                json!({ "subject": subject, "email": email, "role": role }),
            )
            .await;
        let b = Browser::new(&self.h);
        b.follow(link["url"].as_str().unwrap()).await;
        let (s, session) = b.api(Method::GET, &self.api("/session"), None, None).await;
        assert_eq!(s, 200, "{session}");
        assert!(session["pages"]
            .as_array()
            .unwrap()
            .contains(&json!("approvals")));
        Person {
            b,
            csrf: session["csrf"].as_str().unwrap().into(),
            member: session["member_id"].as_str().unwrap().into(),
            email,
        }
    }

    async fn key_for(&self, owner: Value) -> String {
        let v = self
            .h
            .ok(
                Method::POST,
                &format!("/tenants/{}/projects/orders/keys", self.slug),
                json!({ "name": format!("k{}", Uuid::new_v4().simple()), "owner": owner }),
            )
            .await;
        v["key"].as_str().unwrap_or_else(|| panic!("{v}")).into()
    }

    async fn listed(&self, p: &Person) -> Vec<Value> {
        let (s, v) =
            p.b.api(Method::GET, &self.api("/approvals"), None, None)
                .await;
        assert_eq!(s, 200, "{v}");
        v.as_array().unwrap().clone()
    }

    async fn answer_as(&self, p: &Person, id: Uuid, what: &str) -> u16 {
        let url = self.api(&format!("/approvals/{id}/{what}"));
        p.b.api(Method::POST, &url, None, Some(&p.csrf)).await.0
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

    /// A webhook that gets `approval.requested`.
    async fn hook(&self) -> String {
        let v = self
            .h
            .ok(
                Method::POST,
                "/webhooks",
                json!({ "url": "https://hooks.example.com/in", "events": ["approval.requested"] }),
            )
            .await;
        v["id"].as_str().unwrap().into()
    }

    /// Events queued for `hook` about this tenant (other tests queue too).
    async fn events(&self, hook: &str) -> Vec<Value> {
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT body::text FROM webhook_outbox WHERE endpoint_id = $1")
                .bind(hook)
                .fetch_all(pg_test::operator_pool(&self.h.state.store))
                .await
                .unwrap();
        rows.iter()
            .map(|b| serde_json::from_str::<Value>(b).unwrap())
            .filter(|b| b["data"]["tenant"] == self.slug.as_str())
            .collect()
    }

    async fn event(&self, hook: &str) -> Value {
        for _ in 0..100 {
            if let Some(e) = self.events(hook).await.pop() {
                return e;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no event was queued");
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

fn waiting_call(project_id: Uuid) -> NewPendingApproval {
    NewPendingApproval {
        id: Uuid::new_v4(),
        project_id,
        tool_id: Uuid::new_v4(),
        tool_name: "refund".into(),
        client: None,
        asked_by: "x".into(),
        identity: None,
        arguments: json!({}),
        asked_client: false,
        timeout: Duration::from_secs(300),
    }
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
        f.ts.open_approval(&waiting_call(f.project)).await.unwrap();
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

// ---- answering in the portal and the dashboard ------------------------------

#[tokio::test]
async fn member_sees_only_their_own() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let (ann, ben) = (f.person("member").await, f.person("member").await);
    let key = f.key_for(json!({ "member": ann.member })).await;
    let call = f.call_with(&key).await;
    let w = f.waiting().await;

    let mine = f.listed(&ann).await;
    assert_eq!(mine.len(), 1);
    let c = &mine[0];
    assert_eq!(c["id"], json!(w.id));
    assert_eq!(c["asked_by"], json!(ann.email));
    assert_eq!(
        (&c["tool_name"], &c["project_slug"]),
        (&json!("refund"), &json!("orders"))
    );
    assert_eq!(c["project_name"], "Orders");
    assert_eq!(c["arguments"]["order"], 42);
    let left = c["seconds_left"].as_i64().unwrap();
    assert!((280..=300).contains(&left), "{left}");
    assert!(!mine[0].to_string().contains("hunter2"));
    assert!(c.get("identity").is_none(), "{c}");

    assert!(f.listed(&ben).await.is_empty());
    assert_eq!(f.answer_as(&ben, w.id, "approve").await, 404);
    assert_eq!(f.hits().await, 0);
    assert_eq!(f.answer_as(&ann, w.id, "approve").await, 204);
    let (is_error, text) = answer(call).await;
    assert!(!is_error, "{text}");
    // Too late for a second answer.
    assert_eq!(f.answer_as(&ann, w.id, "deny").await, 404);
}

#[tokio::test]
async fn admin_answers_key_user_calls() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let (admin, member) = (f.person("admin").await, f.person("member").await);
    let user =
        f.ts.add_user(
            &forge_store::NewTenantUser {
                contact_email: None,
                login: "ravi".into(),
                display_name: "Ravi".into(),
                projects: None,
            },
            "test",
        )
        .await
        .unwrap();
    let key = f.key_for(json!({ "user": user.id })).await;
    let call = f.call_with(&key).await;
    let w = f.waiting().await;
    assert_eq!(f.answer_as(&member, w.id, "approve").await, 404);
    let all = f.listed(&admin).await;
    assert_eq!(all[0]["asked_by"], "ravi (access key)");
    assert_eq!(f.answer_as(&admin, w.id, "approve").await, 204);
    let (is_error, text) = answer(call).await;
    assert!(!is_error, "{text}");
}

#[tokio::test]
async fn ownerless_key_needs_an_admin() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let (admin, member) = (f.person("admin").await, f.person("member").await);
    let call = f.call(Plain).await;
    let w = f.waiting().await;
    assert!(f.listed(&member).await.is_empty());
    assert_eq!(f.answer_as(&member, w.id, "deny").await, 404);
    assert_eq!(f.answer_as(&admin, w.id, "deny").await, 204);
    let (is_error, text) = answer(call).await;
    assert!(is_error);
    assert!(text.contains(&format!("{} denied", admin.email)), "{text}");
    assert_eq!(f.hits().await, 0);
}

#[tokio::test]
async fn lost_project_access_blocks_the_answer() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    f.ts.create_project(&ProjectInput {
        name: "Other".into(),
        slug: Some("other".into()),
    })
    .await
    .unwrap();
    // A member who loses the project, and an admin who loses the role,
    // both with the page open.
    let (ann, boss) = (f.person("member").await, f.person("admin").await);
    let key = f.key_for(json!({ "member": ann.member })).await;
    let _call = f.call_with(&key).await;
    let w = f.waiting().await;
    assert_eq!(f.listed(&boss).await.len(), 1);
    for (id, change) in [
        (&ann.member, json!({ "projects": ["other"] })),
        (&boss.member, json!({ "role": "member" })),
    ] {
        f.h.ok(
            Method::PATCH,
            &format!("/tenants/{}/members/{id}", f.slug),
            change,
        )
        .await;
    }
    for p in [&ann, &boss] {
        assert!(f.listed(p).await.is_empty());
        assert_eq!(f.answer_as(p, w.id, "approve").await, 404);
    }
    assert_eq!(f.hits().await, 0);
}

#[tokio::test]
async fn other_tenant_gets_404() {
    let (Some(f), Some(g)) = (Fixture::start().await, Fixture::start().await) else {
        return;
    };
    let _call = f.call(Plain).await;
    let w = f.waiting().await;
    let stranger = g.person("admin").await;
    assert!(g.listed(&stranger).await.is_empty());
    assert_eq!(g.answer_as(&stranger, w.id, "approve").await, 404);
    // Not a call id at all.
    let url = g.api("/approvals/nonsense/approve");
    let r = stranger
        .b
        .api(Method::POST, &url, None, Some(&stranger.csrf))
        .await;
    assert_eq!(r.0, 404);
    assert_eq!(f.waiting().await.id, w.id);
}

#[tokio::test]
async fn missing_csrf_is_refused() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let admin = f.person("admin").await;
    let _call = f.call(Plain).await;
    let w = f.waiting().await;
    let url = f.api(&format!("/approvals/{}/approve", w.id));
    for csrf in [None, Some("wrong")] {
        assert_eq!(admin.b.api(Method::POST, &url, None, csrf).await.0, 403);
    }
    let out = Browser::new(&f.h);
    assert_eq!(out.api(Method::POST, &url, None, None).await.0, 401);
    assert_eq!(f.waiting().await.id, w.id);
}

#[tokio::test]
async fn answer_is_audited_and_in_the_call_log() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let admin = f.person("admin").await;
    let call = f.call(Plain).await;
    let w = f.waiting().await;
    assert_eq!(f.answer_as(&admin, w.id, "approve").await, 204);
    answer(call).await;
    let logged = f.last_call().await;
    assert_eq!(logged["approval"]["decided_by"], json!(admin.email));
    let audit =
        f.h.ok(
            Method::GET,
            &format!("/audit?tenant={}", f.slug),
            Value::Null,
        )
        .await
        .to_string();
    assert!(
        audit.contains(&format!("/portal/api/approvals/{}/approve", w.id)),
        "{audit}"
    );
}

#[tokio::test]
async fn operator_only_reaches_home_tenant() {
    let _home = HOME.lock().await;
    let Some(mut f) = Fixture::start().await else {
        return;
    };
    let mut state = f.h.state.clone();
    let home = ensure_home(&mut state).await.unwrap();
    f.h = f.h.restart_with(state).await;
    let op = f.h.state.store.operator();
    let home =
        f.h.state
            .store
            .tenant(op.tenant_by_slug(&home).await.unwrap().id);
    let project = home
        .create_project(&ProjectInput {
            name: "Mine".into(),
            slug: None,
        })
        .await
        .unwrap()
        .id;
    let mut mine = waiting_call(project);
    mine.asked_by = "operator (access key)".into();
    home.open_approval(&mine).await.unwrap();
    let theirs = waiting_call(f.project);
    f.ts.open_approval(&theirs).await.unwrap();

    let list = f.h.ok(Method::GET, "/approvals", Value::Null).await;
    let ids: Vec<&Value> = list.as_array().unwrap().iter().map(|c| &c["id"]).collect();
    assert_eq!(ids, [&json!(mine.id)]);
    assert_eq!(list[0]["project_name"], "Mine");
    assert!(list[0].get("identity").is_none());
    // Exactly the documented fields.
    let doc: Value = serde_json::from_str(include_str!("../src/hosted/openapi.json")).unwrap();
    let example = &doc["paths"]["/operator/v1/approvals"]["get"]["responses"]["200"]["content"]
        ["application/json"]["example"][0];
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&list[0]), keys(example));

    let post = |id: Uuid, what: &str| (Method::POST, format!("/approvals/{id}/{what}"));
    let boot = hosted_common::BOOT;
    let (m, p) = post(theirs.id, "approve");
    assert_eq!(f.h.api(m, &p, boot, Value::Null).await.0, 404);
    assert!(f.ts.get_approval(theirs.id).await.is_ok());

    let weak =
        f.h.ok(
            Method::POST,
            "/tokens",
            json!({ "name": format!("w{}", Uuid::new_v4().simple()), "scopes": ["tenants:read"] }),
        )
        .await;
    let weak = weak["token"].as_str().unwrap();
    assert_eq!(
        f.h.api(Method::GET, "/approvals", weak, Value::Null)
            .await
            .0,
        403
    );
    let (m, p) = post(mine.id, "approve");
    assert_eq!(f.h.api(m, &p, weak, Value::Null).await.0, 403);

    let (m, p) = post(mine.id, "deny");
    assert_eq!(f.h.api(m, &p, boot, Value::Null).await.0, 204);
    let (d, by) = home.poll_approval(mine.id, false).await.unwrap().unwrap();
    assert_eq!(d, ApprovalDecision::Denied);
    assert!(by.is_some());
}

#[tokio::test]
async fn approval_event_has_no_arguments() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let hook = f.hook().await;
    let call = f.call(Plain).await;
    let w = f.waiting().await;
    let e = f.event(&hook).await;
    assert_eq!(e["type"], "approval.requested");
    let d = &e["data"];
    assert_eq!(d["approval_id"], json!(w.id));
    assert_eq!(d["tenant_id"], json!(f.ts.tenant()));
    assert_eq!(d["project"], "orders");
    assert_eq!(d["project_id"], json!(f.project));
    assert_eq!(d["tool"], "refund");
    assert_eq!(d["asked_by"], json!(w.asked_by));
    assert_eq!(d["client"], json!(w.client));
    assert!(d["expires_at"].is_string());
    let page = format!("https://{BASE}/t/{}/#/approvals", f.slug);
    assert_eq!(d["url"], page.as_str());
    assert!(d.get("arguments").is_none());
    let all = e.to_string();
    assert!(
        !all.contains("hunter2") && !all.contains("password"),
        "{all}"
    );
    assert!(f.decide(w.id, ApprovalDecision::Denied).await);
    answer(call).await;
    assert_eq!(f.events(&hook).await.len(), 1);
}

#[tokio::test]
async fn no_event_while_the_client_is_asking() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let hook = f.hook().await;
    let call = f.call(asking(Answer::Never)).await;
    let w = f.waiting().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(f.events(&hook).await.is_empty());
    assert!(f.decide(w.id, ApprovalDecision::Denied).await);
    answer(call).await;
    assert!(f.events(&hook).await.is_empty());

    // A prompt that fails is announced, once.
    let call = f.call(asking(Answer::Break)).await;
    let w = f.waiting().await;
    assert_eq!(f.event(&hook).await["data"]["approval_id"], json!(w.id));
    assert!(f.decide(w.id, ApprovalDecision::Denied).await);
    answer(call).await;
    assert_eq!(f.events(&hook).await.len(), 1);
}

#[tokio::test]
async fn event_failure_does_not_stop_the_call() {
    let Some(mut f) = Fixture::start().await else {
        return;
    };
    let hook = f.hook().await;
    // Approvals queue events over connections that are closed.
    let broken = forge_store::Store::open_pg(
        &pg_test::url_for(NAME, "forge_app").unwrap(),
        &pg_test::url_for(NAME, "forge_operator").unwrap(),
    )
    .await
    .unwrap();
    pg_test::operator_pool(&broken).close().await;
    let mut state = f.h.state.clone();
    let shared = PgApprovals::new(broken, state.cfg.clone());
    state.exec.approvals = forge_mcp::approvals::Approvals::shared(Arc::new(shared));
    f.h = f.h.restart_with(state).await;
    let call = f.call(Plain).await;
    let w = f.waiting().await;
    assert!(f.decide(w.id, ApprovalDecision::Approved).await);
    let (is_error, text) = answer(call).await;
    assert!(!is_error, "{text}");
    assert_eq!(f.hits().await, 1);
    assert!(f.events(&hook).await.is_empty());
}

#[tokio::test]
async fn my_projects_event_opens_the_dashboard() {
    use forge_mcp::approvals::{PendingApproval, SharedApprovals};
    let _home = HOME.lock().await;
    let Some(f) = Fixture::start().await else {
        return;
    };
    let hook = f.hook().await;
    let mut state = f.h.state.clone();
    let home = ensure_home(&mut state).await.unwrap();
    let t = state.store.operator().tenant_by_slug(&home).await.unwrap();
    let ts = state.store.tenant(t.id);
    let input = ProjectInput {
        name: "Announced".into(),
        slug: None,
    };
    let now = chrono::Utc::now();
    let call = PendingApproval {
        id: Uuid::new_v4(),
        project_id: ts.create_project(&input).await.unwrap().id,
        tool_id: Uuid::new_v4(),
        tool_name: "refund".into(),
        client: None,
        arguments: json!({}),
        created_at: now,
        expires_at: now + chrono::Duration::seconds(60),
        asked_client: false,
    };
    let caller = forge_mcp::Caller {
        origin: "mcp",
        client: None,
        approval: None,
        key: None,
        parent: None,
        depth: 0,
        connection: None,
        server_name: None,
    };
    // Made at startup, before the My projects tenant is known.
    let shared = PgApprovals::new(f.h.state.store.clone(), f.h.state.cfg.clone());
    shared.open(&ts, &call, &caller).await.unwrap();
    ts.end_approval(call.id, ApprovalDecision::Cancelled, None)
        .await
        .unwrap();
    let f = Fixture { slug: home, ..f };
    assert_eq!(
        f.event(&hook).await["data"]["url"],
        format!("https://{BASE}/#/approvals").as_str()
    );
}

/// The open page asks every few seconds; that must not keep someone who
/// left signed in.
#[tokio::test]
async fn refreshing_the_list_is_not_activity() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let ann = f.person("admin").await;
    let pool = pg_test::operator_pool(&f.h.state.store);
    let minutes_idle = || async {
        sqlx::query_scalar::<_, f64>(
            "SELECT (extract(epoch FROM now() - max(last_seen_at)) / 60)::float8 \
             FROM portal_sessions WHERE tenant_id = $1",
        )
        .bind(f.ts.tenant().0.to_string())
        .fetch_one(pool)
        .await
        .unwrap()
    };
    sqlx::query(
        "UPDATE portal_sessions SET last_seen_at = now() - interval '1 hour' WHERE tenant_id = $1",
    )
    .bind(f.ts.tenant().0.to_string())
    .execute(pool)
    .await
    .unwrap();
    f.listed(&ann).await;
    assert!(minutes_idle().await > 59.0);
    let (s, _) = ann.b.api(Method::GET, &f.api("/session"), None, None).await;
    assert_eq!(s, 200);
    assert!(minutes_idle().await < 1.0);
}

// ---- while a call waits ------------------------------------------------------

#[tokio::test]
async fn lost_connection_removes_the_call() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let host = format!("{BASE}/t/{}", f.slug);
    let (http, url) = (f.h.http(&host), f.h.url(&host, "/mcp/orders"));
    let post = |session: Option<String>, body: Value| {
        let mut r = http
            .post(&url)
            .bearer_auth(&f.key)
            .header("accept", "application/json, text/event-stream")
            .json(&body);
        if let Some(s) = session {
            r = r
                .header("mcp-session-id", s)
                .header("mcp-protocol-version", "2025-06-18");
        }
        r.send()
    };
    let hello = post(
        None,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": { "name": "app", "version": "1" }
        }}),
    )
    .await
    .unwrap();
    let session = hello.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    hello.text().await.unwrap();
    let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    post(Some(session.clone()), ready).await.unwrap();
    let call = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": "refund", "arguments": { "order": 42 } } });
    let stream = post(Some(session), call).await.unwrap();
    assert_eq!(stream.status(), 200);
    let w = f.waiting().await;
    // The app crashes: no cancel message, only a closed connection.
    drop(stream);
    f.nothing_waiting().await;
    assert!(!f.decide(w.id, ApprovalDecision::Approved).await);
    assert_eq!(f.hits().await, 0);
}

#[tokio::test]
async fn sessions_outlast_the_longest_wait() {
    let keep = mcp_forge::mcp_http::session_manager()
        .session_config
        .keep_alive
        .unwrap();
    assert!(keep.as_secs() > u64::from(forge_core::MAX_APPROVAL_TIMEOUT_SECS));
}

#[tokio::test]
async fn removed_access_is_not_run() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let revoked = f.key_for(f.h.owner(&f.slug).await).await;
    let ann = f.person("member").await;
    let members = f.key_for(json!({ "member": ann.member })).await;
    for (key, what) in [(revoked, "key"), (members, "member")] {
        let call = f.call_with(&key).await;
        let w = f.waiting().await;
        if what == "key" {
            let (_, k) =
                f.h.state
                    .store
                    .operator()
                    .resolve_api_key(&key)
                    .await
                    .unwrap()
                    .unwrap();
            f.ts.delete_api_key(f.project, k.id).await.unwrap();
        } else {
            let path = format!("/tenants/{}/members/{}", f.slug, ann.member);
            f.h.ok(Method::DELETE, &path, json!(null)).await;
        }
        // Whoever has the page open may still answer in time.
        f.decide(w.id, ApprovalDecision::Approved).await;
        let (is_error, text) = answer(call).await;
        assert!(is_error, "{what}");
        assert_eq!(
            text, "Not run: the caller lost access while the call was waiting.",
            "{what}"
        );
        assert_eq!(f.hits().await, 0, "{what}");
    }
}

#[tokio::test]
async fn chain_is_not_run_once_the_project_is_read_only() {
    let Some(f) = Fixture::start().await else {
        return;
    };
    let input: ToolInput = serde_json::from_value(json!({
        "name": "refund_all", "description": "Refunds", "kind": { "type": "chain", "steps": [
            { "tool": "refund" }
        ] }
    }))
    .unwrap();
    f.ts.create_tool(f.project, &input).await.unwrap();
    f.h.state.changes.notify(f.project);
    let c = f.connect(Plain).await;
    let call = tokio::spawn(async move {
        c.call_tool(CallToolRequestParams::new("refund_all"))
            .await
            .unwrap()
    });
    let w = f.waiting().await;
    let mut st = f.ts.get_project(f.project).await.unwrap().settings;
    st.read_only = true;
    f.ts.update_project_settings(f.project, &st).await.unwrap();
    assert!(f.decide(w.id, ApprovalDecision::Approved).await);
    let (is_error, text) = answer(call).await;
    assert!(is_error);
    assert!(text.contains("this tool changed"), "{text}");
    assert_eq!(f.hits().await, 0);
}
