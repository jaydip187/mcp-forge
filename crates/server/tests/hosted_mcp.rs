//! Hosted MCP endpoints: tenant routing by host or path, and access keys
//! that only work on their own tenant's project.

use std::net::SocketAddr;

use forge_core::{ProjectInput, TenantId, ToolInput};
use forge_store::{pg_test, ApiKeyInput, CallFilter, NewTenant};
use mcp_forge::hosted::resolve::{resolve_tenant, Resolved};
use mcp_forge::hosted::{router, startup, HostedArgs, HostedState};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;
use serde_json::json;
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");
const BASE: &str = "mcp.test";

#[test]
fn host_variants_resolve_or_404() {
    use Resolved::*;
    let cases: &[(&str, &str, Resolved)] = &[
        ("acme.mcp.test", "/mcp/crm", Subdomain("acme".into())),
        ("ACME.MCP.TEST.", "/mcp/crm", Subdomain("acme".into())),
        ("acme.mcp.test:8443", "/mcp/crm", Subdomain("acme".into())),
        ("a.b.mcp.test", "/mcp/crm", Unknown),
        ("mcp.test", "/t/acme/mcp/crm", Path("acme".into())),
        ("MCP.test:443", "/t/acme/mcp/crm", Path("acme".into())),
        ("mcp.test", "/mcp/crm", Base),
        ("evil.com", "/mcp/crm", Unknown),
        ("acme.mcp.test.evil.com", "/mcp/crm", Unknown),
        ("xmcp.test", "/mcp/crm", Unknown),
        ("Bad_Slug.mcp.test", "/mcp/crm", Unknown),
        ("", "/mcp/crm", Unknown),
    ];
    for (host, path, want) in cases {
        assert_eq!(&resolve_tenant(host, path, BASE), want, "{host} {path}");
    }
}

struct Harness {
    state: HostedState,
    addr: SocketAddr,
    _kek: tempfile::NamedTempFile,
}

struct TenantFixture {
    id: TenantId,
    slug: String,
    key: String,
    other_key: String,
}

impl Harness {
    async fn start() -> Option<Self> {
        Self::start_with(false).await
    }

    /// With `open_egress`, tools may reach loopback (test upstreams); the
    /// tenant call gate stays.
    async fn start_with(open_egress: bool) -> Option<Self> {
        pg_test::store(NAME).await?;
        let kek = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(kek.path(), "6c".repeat(32)).unwrap();
        let args = HostedArgs {
            database_url: pg_test::url_for(NAME, "forge_app"),
            operator_database_url: pg_test::url_for(NAME, "forge_operator"),
            base_domain: Some(BASE.into()),
            kms: Some(format!("local:{}", kek.path().display())),
            public_scheme: "http".into(),
            ui: "portal".into(),
            bootstrap_token: None,
            purge_grace_days: 30,
            ..Default::default()
        };
        let mut state = startup::prepare(&args).await.unwrap();
        if open_egress {
            let gate = state
                .exec
                .gate
                .clone()
                .expect("hosted executors have a gate");
            state.exec = forge_mcp::Executors::new(state.secrets.clone()).with_gate(gate);
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Some(Self {
            state,
            addr,
            _kek: kek,
        })
    }

    /// A tenant with projects `crm` (one tool, two keys... one for `crm`,
    /// one for `other`) and `other`.
    async fn tenant(&self, tool: &str) -> TenantFixture {
        let slug = format!("t{}", &Uuid::new_v4().simple().to_string()[..10]);
        let (wrapped, kek) = self.state.deks.new_wrapped_key().await.unwrap();
        let t = self
            .state
            .store
            .operator()
            .create_tenant(
                &NewTenant {
                    slug: slug.clone(),
                    name: slug.clone(),
                    external_ref: None,
                    // Keys on, as for tenants from before the switches.
                    policy: forge_core::TenantPolicy {
                        inbound: forge_core::InboundPolicy {
                            api_key: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    subdomain_enabled: true,
                    inbound_choice: forge_core::InboundChoice::all_on(),
                },
                &wrapped,
                &kek,
            )
            .await
            .unwrap();
        let ts = self.state.store.tenant(t.id);
        let crm = ts
            .create_project(&ProjectInput {
                name: "CRM".into(),
                slug: Some("crm".into()),
            })
            .await
            .unwrap();
        let other = ts
            .create_project(&ProjectInput {
                name: "Other".into(),
                slug: Some("other".into()),
            })
            .await
            .unwrap();
        let input: ToolInput = serde_json::from_value(json!({
            "name": tool, "description": "Ping",
            "kind": { "type": "http", "method": "GET", "base_url": "http://127.0.0.1:9", "path_template": "/" }
        }))
        .unwrap();
        ts.create_tool(crm.id, &input).await.unwrap();
        let key_input = ApiKeyInput {
            name: "ci".into(),
            tools: None,
            expires_at: None,
        };
        let (_, key) = ts
            .create_api_key(crm.id, &key_input, None, None)
            .await
            .unwrap();
        let (_, other_key) = ts
            .create_api_key(other.id, &key_input, None, None)
            .await
            .unwrap();
        TenantFixture {
            id: t.id,
            slug,
            key,
            other_key,
        }
    }

    fn http(&self, host: &str) -> reqwest::Client {
        reqwest::Client::builder()
            .resolve(host, self.addr)
            .build()
            .unwrap()
    }

    fn url(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.addr.port())
    }

    /// Status of an MCP `initialize` POST.
    async fn status(&self, host: &str, path: &str, key: Option<&str>) -> (u16, String) {
        let mut req = self
            .http(host)
            .post(self.url(host, path))
            .header("accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": { "name": "t", "version": "1" } }
            }));
        if let Some(k) = key {
            req = req.bearer_auth(k);
        }
        let r = req.send().await.unwrap();
        let status = r.status().as_u16();
        (status, r.text().await.unwrap_or_default())
    }

    async fn tools(&self, host: &str, path: &str, key: &str) -> Vec<String> {
        let config =
            StreamableHttpClientTransportConfig::with_uri(self.url(host, path)).auth_header(key);
        let transport = StreamableHttpClientTransport::with_client(self.http(host), config);
        let c = ().serve(transport).await.unwrap();
        let names = c
            .list_all_tools()
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        c.cancel().await.unwrap();
        names
    }
}

#[tokio::test]
async fn key_works_on_own_tenant_only() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    let b = h.tenant("ping_b").await;
    let a_host = format!("{}.{BASE}", a.slug);
    let b_host = format!("{}.{BASE}", b.slug);
    assert_eq!(h.tools(&a_host, "/mcp/crm", &a.key).await, ["ping_a"]);
    assert_eq!(h.tools(&b_host, "/mcp/crm", &b.key).await, ["ping_b"]);
    // A's key on B's host, and A's `other` key on A's `crm`.
    assert_eq!(h.status(&b_host, "/mcp/crm", Some(&a.key)).await.0, 401);
    assert_eq!(
        h.status(&a_host, "/mcp/crm", Some(&a.other_key)).await.0,
        401
    );
    assert_eq!(h.status(&a_host, "/mcp/other", Some(&a.key)).await.0, 401);
    // Unknown tenant, unknown project, base host without /t/.
    let ghost = format!("ghost{}.{BASE}", &Uuid::new_v4().simple().to_string()[..6]);
    assert_eq!(h.status(&ghost, "/mcp/crm", Some(&a.key)).await.0, 404);
    assert_eq!(h.status(BASE, "/mcp/crm", Some(&a.key)).await.0, 404);
    assert_eq!(h.status(&a_host, "/mcp/nope", Some(&a.key)).await.0, 401);
}

#[tokio::test]
async fn path_mode_works() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    let path = format!("/t/{}/mcp/crm", a.slug);
    assert_eq!(h.tools(BASE, &path, &a.key).await, ["ping_a"]);
    // Path mode only on the base host.
    let a_host = format!("{}.{BASE}", a.slug);
    assert_eq!(h.status(&a_host, &path, Some(&a.key)).await.0, 404);
}

#[tokio::test]
async fn missing_and_garbage_keys_get_same_401() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    let b = h.tenant("ping_b").await;
    let host = format!("{}.{BASE}", a.slug);
    let mut bodies = Vec::new();
    for key in [
        None,
        Some("garbage"),
        Some("mcpf_unknown"),
        Some(b.key.as_str()),
    ] {
        let (status, body) = h.status(&host, "/mcp/crm", key).await;
        assert_eq!(status, 401, "{key:?}");
        bodies.push(body);
    }
    assert!(
        bodies[0].contains("invalid or missing access key"),
        "{}",
        bodies[0]
    );
    assert!(bodies.iter().all(|b| b == &bodies[0]), "{bodies:?}");
}

#[tokio::test]
async fn suspended_tenant_is_refused() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    let host = format!("{}.{BASE}", a.slug);
    h.state
        .store
        .operator()
        .set_status(a.id, forge_core::TenantStatus::Suspended)
        .await
        .unwrap();
    let (status, body) = h.status(&host, "/mcp/crm", Some(&a.key)).await;
    assert_eq!(status, 403);
    assert!(body.contains("tenant_suspended"), "{body}");
}

#[tokio::test]
async fn call_log_records_tenant_and_key() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    let b = h.tenant("ping_b").await;
    let host = format!("{}.{BASE}", a.slug);
    let config = StreamableHttpClientTransportConfig::with_uri(h.url(&host, "/mcp/crm"))
        .auth_header(a.key.as_str());
    let c = ()
        .serve(StreamableHttpClientTransport::with_client(
            h.http(&host),
            config,
        ))
        .await
        .unwrap();
    // The upstream is loopback, so hosted egress refuses it; the call is still logged.
    let _ = c
        .call_tool(rmcp::model::CallToolRequestParams::new("ping_a"))
        .await;
    c.cancel().await.unwrap();
    let ta = h.state.store.tenant(a.id);
    let crm = ta.get_project_by_slug("crm").await.unwrap();
    let calls = ta
        .list_calls(crm.id, &CallFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].api_key.as_deref(), Some("ci"));
    let tb = h.state.store.tenant(b.id);
    let crm_b = tb.get_project_by_slug("crm").await.unwrap();
    assert!(tb
        .list_calls(crm_b.id, &CallFilter::default(), 10)
        .await
        .unwrap()
        .is_empty());
}

impl Harness {
    async fn set_limits(&self, t: TenantId, f: impl FnOnce(&mut forge_core::Limits)) {
        let op = self.state.store.operator();
        let mut policy = op.get_tenant(t).await.unwrap().policy;
        f(&mut policy.limits);
        op.update_tenant(
            t,
            &forge_store::TenantPatch {
                policy: Some(policy),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }

    /// Status and `Retry-After` of a bare `initialize`.
    async fn status_and_retry(&self, host: &str, key: &str) -> (u16, Option<String>) {
        let r = self
            .http(host)
            .post(self.url(host, "/mcp/crm"))
            .header("accept", "application/json, text/event-stream")
            .bearer_auth(key)
            .json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": { "name": "t", "version": "1" } }
            }))
            .send()
            .await
            .unwrap();
        let retry = r
            .headers()
            .get("retry-after")
            .map(|v| v.to_str().unwrap().to_owned());
        (r.status().as_u16(), retry)
    }

    async fn call(&self, slug: &str, key: &str, tool: &str) -> Vec<(bool, String)> {
        self.calls(slug, key, tool, 1).await
    }

    async fn calls(&self, slug: &str, key: &str, tool: &str, n: usize) -> Vec<(bool, String)> {
        let host = format!("{slug}.{BASE}");
        let config = StreamableHttpClientTransportConfig::with_uri(self.url(&host, "/mcp/crm"))
            .auth_header(key);
        let c = ()
            .serve(StreamableHttpClientTransport::with_client(
                self.http(&host),
                config,
            ))
            .await
            .unwrap();
        let mut out = Vec::new();
        for _ in 0..n {
            let r = c
                .call_tool(rmcp::model::CallToolRequestParams::new(tool.to_owned()))
                .await
                .unwrap();
            let text = r
                .content
                .iter()
                .filter_map(|c| c.as_text().map(|t| t.text.clone()))
                .collect::<String>();
            out.push((r.is_error == Some(true), text));
        }
        c.cancel().await.unwrap();
        out
    }
}

#[tokio::test]
async fn request_rate_gets_429_with_retry_after() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    h.set_limits(a.id, |l| {
        l.requests_per_sec = 1;
        l.burst = 1;
    })
    .await;
    let host = format!("{}.{BASE}", a.slug);
    assert_eq!(h.status_and_retry(&host, &a.key).await.0, 200);
    let (status, retry) = h.status_and_retry(&host, &a.key).await;
    assert_eq!(status, 429);
    let secs: u64 = retry.expect("Retry-After").parse().unwrap();
    assert!((1..=2).contains(&secs), "{secs}");
}

#[tokio::test]
async fn other_tenant_unaffected() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    let b = h.tenant("ping_b").await;
    h.set_limits(a.id, |l| {
        l.requests_per_sec = 1;
        l.burst = 1;
    })
    .await;
    let (ah, bh) = (format!("{}.{BASE}", a.slug), format!("{}.{BASE}", b.slug));
    h.status_and_retry(&ah, &a.key).await;
    assert_eq!(h.status_and_retry(&ah, &a.key).await.0, 429);
    for _ in 0..3 {
        assert_eq!(h.status_and_retry(&bh, &b.key).await.0, 200);
    }
}

#[tokio::test]
async fn tool_rate_is_an_error_result() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    h.set_limits(a.id, |l| l.tool_calls_per_min = 1).await;
    let out = h.calls(&a.slug, &a.key, "ping_a", 2).await;
    // The first runs (and fails: loopback is refused); the second is limited.
    assert!(!out[0].1.contains("Rate limit"), "{out:?}");
    assert!(out[1].0, "{out:?}");
    assert!(
        out[1]
            .1
            .starts_with("Rate limit for this workspace reached; retry in "),
        "{out:?}"
    );
    // Logged as limited (usage counts it as rate_limited), not as an error.
    let ts = h.state.store.tenant(a.id);
    let crm = ts
        .list_projects()
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.slug == "crm")
        .unwrap()
        .id;
    let limited = CallFilter {
        status: Some(forge_core::CallStatus::Limited),
        ..CallFilter::default()
    };
    let mut n = 0;
    for _ in 0..40 {
        n = ts.list_calls(crm, &limited, 10).await.unwrap().len();
        if n > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(n, 1);
}

#[tokio::test]
async fn approval_without_elicitation_fails_at_once() {
    // Hosted mode has no approvals page: a client that can't show the
    // prompt gets the refusal now, not after the approval timeout.
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    let ts = h.state.store.tenant(a.id);
    let crm = ts.get_project_by_slug("crm").await.unwrap();
    let input: ToolInput = serde_json::from_value(json!({
        "name": "guarded", "description": "Needs a person",
        "kind": { "type": "http", "method": "POST", "base_url": "http://127.0.0.1:9", "path_template": "/" },
        "require_approval": true
    }))
    .unwrap();
    ts.create_tool(crm.id, &input).await.unwrap();
    let started = std::time::Instant::now();
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        h.call(&a.slug, &a.key, "guarded"),
    )
    .await
    .expect("the call waited for an approval nobody can give");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(out[0].0, "{out:?}");
    // Hosted has no web UI or `mcp-forge serve` to point at.
    assert_eq!(
        out[0].1,
        "Not run: this tool needs a person's approval, and this app can't ask for it. \
         Use an MCP client that supports approval prompts (elicitation), or ask the \
         workspace owner to turn off approval for this tool.",
        "{out:?}"
    );
}

#[tokio::test]
async fn timeout_is_clamped() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let Some(h) = Harness::start_with(true).await else {
        return;
    };
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(1)))
        .mount(&upstream)
        .await;
    let a = h.tenant("ping_a").await;
    let ts = h.state.store.tenant(a.id);
    let crm = ts.get_project_by_slug("crm").await.unwrap();
    let input: ToolInput = serde_json::from_value(json!({
        "name": "slow", "description": "Slow",
        "kind": { "type": "http", "method": "GET", "base_url": upstream.uri(),
                  "path_template": "/", "timeout_ms": 60000 }
    }))
    .unwrap();
    ts.create_tool(crm.id, &input).await.unwrap();
    h.set_limits(a.id, |l| l.max_timeout_ms = 200).await;
    let started = std::time::Instant::now();
    let out = h.call(&a.slug, &a.key, "slow").await;
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "{:?}",
        started.elapsed()
    );
    assert!(out[0].0, "{out:?}");
    assert!(out[0].1.contains("timed out after 200 ms"), "{out:?}");
}

#[tokio::test]
async fn bad_keys_dont_use_the_tenants_rate() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    h.set_limits(a.id, |l| {
        l.requests_per_sec = 1;
        l.burst = 1;
    })
    .await;
    let host = format!("{}.{BASE}", a.slug);
    // Anyone who knows the slug can send these; they must not lock the tenant out.
    for _ in 0..5 {
        assert_eq!(
            h.status_and_retry(&host, "mcpf_not_a_real_key").await.0,
            401
        );
    }
    assert_eq!(h.status_and_retry(&host, &a.key).await.0, 200);
}

#[tokio::test]
async fn allowlist_applies_to_existing_tools() {
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let Some(h) = Harness::start_with(true).await else {
        return;
    };
    let upstream = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&upstream)
        .await;
    let a = h.tenant("ping_a").await;
    let ts = h.state.store.tenant(a.id);
    let crm = ts.get_project_by_slug("crm").await.unwrap();
    let input: ToolInput = serde_json::from_value(json!({
        "name": "fetch", "description": "Fetch",
        "kind": { "type": "http", "method": "GET", "base_url": upstream.uri(), "path_template": "/" }
    }))
    .unwrap();
    ts.create_tool(crm.id, &input).await.unwrap();
    // Allowed while egress is public.
    assert!(!h.call(&a.slug, &a.key, "fetch").await[0].0);
    // The operator narrows egress afterwards: the same tool is refused.
    let op = h.state.store.operator();
    let mut policy = op.get_tenant(a.id).await.unwrap().policy;
    policy.egress =
        serde_json::from_value(json!({ "mode": "allowlist", "hosts": ["api.example.com"] }))
            .unwrap();
    op.update_tenant(
        a.id,
        &forge_store::TenantPatch {
            policy: Some(policy),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let out = h.call(&a.slug, &a.key, "fetch").await;
    assert!(out[0].0, "{out:?}");
    assert!(out[0].1.contains("egress allowlist"), "{out:?}");
}

/// The same server with `default_tenant` set, as after a self-hosted upgrade.
async fn with_default_tenant(h: &Harness, slug: &str) -> Harness {
    let mut state = h.state.clone();
    let mut cfg = (*state.cfg).clone();
    cfg.default_tenant = Some(slug.to_owned());
    state.cfg = std::sync::Arc::new(cfg);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Harness {
        state,
        addr,
        _kek: tempfile::NamedTempFile::new().unwrap(),
    }
}

#[tokio::test]
async fn self_hosted_paths_serve_the_default_tenant() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    let b = h.tenant("ping_b").await;
    let d = with_default_tenant(&h, &a.slug).await;
    // The old self-hosted URL and the tenant path both work for A's key.
    assert_eq!(d.tools(BASE, "/mcp/crm", &a.key).await, ["ping_a"]);
    assert_eq!(
        d.status(BASE, &format!("/t/{}/mcp/crm", a.slug), Some(&a.key))
            .await
            .0,
        200
    );
    // Another tenant's key, and A's key for another project, are refused.
    assert_eq!(d.status(BASE, "/mcp/crm", Some(&b.key)).await.0, 401);
    assert_eq!(d.status(BASE, "/mcp/crm", Some(&a.other_key)).await.0, 401);
    // Without a default tenant the base domain has no /mcp/.
    assert_eq!(h.status(BASE, "/mcp/crm", Some(&a.key)).await.0, 404);
}

#[tokio::test]
async fn portal_only_base_root_goes_to_the_default_tenant_portal() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let a = h.tenant("ping_a").await;
    let d = with_default_tenant(&h, &a.slug).await;
    let client = reqwest::Client::builder()
        .resolve(BASE, d.addr)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let r = client.get(d.url(BASE, "/")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 302);
    assert_eq!(r.headers()["location"], format!("/t/{}/", a.slug).as_str());
}
