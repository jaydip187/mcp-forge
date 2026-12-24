//! A hosted server on the Postgres test database, driven over HTTP only.
#![allow(dead_code)]

pub mod accounts;
pub mod brand;
pub mod browser;
pub mod mock_idp;

use std::net::SocketAddr;

use mcp_forge::hosted::{router, startup, HostedArgs, HostedState};
use reqwest::Method;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;
use serde_json::Value;

pub const BASE: &str = "mcp.test";

pub const BOOT: &str = "bootstrap-token-for-tests-0123456789abcdef";

pub struct Hosted {
    pub state: HostedState,
    pub addr: SocketAddr,
    _kek: tempfile::NamedTempFile,
}

pub type Client = rmcp::service::RunningService<rmcp::RoleClient, ()>;

impl Hosted {
    /// `None` when `MCP_FORGE_PG_ADMIN_URL` isn't set. With `open_egress`,
    /// tools may reach loopback (for a local mock upstream); otherwise the
    /// hosted egress guard is the real one.
    pub async fn start(db: &str, open_egress: bool) -> Option<Self> {
        Self::start_with(db, open_egress, None).await
    }

    /// [`start`](Self::start) signing people in at `idp`.
    pub async fn start_oidc(db: &str, idp: &mock_idp::MockIdp) -> Option<Self> {
        Self::start_with(db, false, Some(idp)).await
    }

    pub async fn start_with(
        db: &str,
        open_egress: bool,
        idp: Option<&mock_idp::MockIdp>,
    ) -> Option<Self> {
        Self::start_args(db, open_egress, idp, |_| {}).await
    }

    /// [`start_with`](Self::start_with), changing the startup arguments.
    pub async fn start_args(
        db: &str,
        open_egress: bool,
        idp: Option<&mock_idp::MockIdp>,
        change: impl FnOnce(&mut HostedArgs),
    ) -> Option<Self> {
        forge_store::pg_test::store(db).await?;
        let kek = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(kek.path(), "5e".repeat(32)).unwrap();
        let args = HostedArgs {
            database_url: forge_store::pg_test::url_for(db, "forge_app"),
            operator_database_url: forge_store::pg_test::url_for(db, "forge_operator"),
            base_domain: Some(BASE.into()),
            kms: Some(format!("local:{}", kek.path().display())),
            public_scheme: "https".into(),
            bootstrap_token: Some(BOOT.into()),
            purge_grace_days: 30,
            oidc_issuer: idp.map(|i| i.issuer()),
            oidc_client_id: idp.map(|_| mock_idp::CLIENT_ID.into()),
            oidc_client_secret: idp.map(|_| mock_idp::CLIENT_SECRET.into()),
            oidc_scopes: None,
            trusted_proxies: vec!["127.0.0.1".parse().unwrap()],
            ui: "console+portal".into(),
            redis_url: None,
            role: Default::default(),
            call_log_retention_days: 30,
            metrics_bind: None,
            kms_previous: vec![],
            doh_url: None,
            user_agent: None,
            external_as_issuer: None,
            external_as_jwks_url: None,
            external_as_tenant_claim: None,
            external_as_email_claim: None,
            default_tenant: None,
        };
        let mut args = args;
        change(&mut args);
        let mut state = startup::prepare(&args).await.unwrap();
        if open_egress {
            let gate = state.exec.gate.clone().unwrap();
            let approvals = state.exec.approvals.clone();
            state.exec = forge_mcp::Executors::new(state.secrets.clone())
                .with_gate(gate)
                .with_identity(state.signer.clone())
                .with_tokens(std::sync::Arc::new(
                    forge_hosted::tokens::PersonTokens::new(state.deks.clone()),
                ))
                .with_user_agent(&state.cfg.user_agent)
                .unwrap();
            state.exec.approvals = approvals;
            state.webhooks = std::sync::Arc::new(mcp_forge::hosted::webhooks::WebhookSender::new(
                Default::default(),
            ));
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

    /// The same database served again with `state` (a changed config).
    pub async fn restart_with(self, state: HostedState) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            state,
            addr,
            _kek: self._kek,
        }
    }

    /// A client that reaches `site`: a host, or a host and path such as
    /// `mcp.test/t/acme`.
    pub fn http(&self, site: &str) -> reqwest::Client {
        let host = site.split('/').next().unwrap();
        reqwest::Client::builder()
            .resolve(host, self.addr)
            .build()
            .unwrap()
    }

    /// `path` on `site` (see [`http`](Self::http)).
    pub fn url(&self, site: &str, path: &str) -> String {
        let (host, prefix) = site.find('/').map_or((site, ""), |i| site.split_at(i));
        format!("http://{host}:{}{prefix}{path}", self.addr.port())
    }

    /// The operator API on the base host: status and JSON body.
    pub async fn api(&self, method: Method, path: &str, token: &str, body: Value) -> (u16, Value) {
        let mut req = self
            .http(BASE)
            .request(method, self.url(BASE, &format!("/operator/v1{path}")))
            .bearer_auth(token);
        if !body.is_null() {
            req = req.json(&body);
        }
        let r = req.send().await.unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// [`api`](Self::api) with the bootstrap token, asserting success.
    pub async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let (status, v) = self.api(method.clone(), path, BOOT, body).await;
        assert!(
            (200..300).contains(&status),
            "{method} {path}: {status} {v}"
        );
        v
    }

    pub async fn tenant_store(&self, slug: &str) -> forge_store::TenantStore {
        let op = self.state.store.operator();
        self.state
            .store
            .tenant(op.tenant_by_slug(slug).await.unwrap().id)
    }

    /// An access-key owner for tenant `slug`: a new user who may use every
    /// project, as the `owner` of a key request.
    pub async fn owner(&self, slug: &str) -> Value {
        let t = self
            .state
            .store
            .operator()
            .tenant_by_slug(slug)
            .await
            .unwrap();
        let user = self
            .state
            .store
            .tenant(t.id)
            .add_user(
                &forge_store::NewTenantUser {
                    contact_email: None,
                    login: format!("key-owner-{}", uuid::Uuid::new_v4().simple()),
                    display_name: "Key owner".into(),
                    projects: None,
                },
                "test",
            )
            .await
            .unwrap();
        serde_json::json!({ "user": user.id })
    }

    /// An ownerless key like those issued before keys had owners (the
    /// API no longer creates them): its secret.
    pub async fn legacy_key(&self, slug: &str, project: &str) -> String {
        let t = self
            .state
            .store
            .operator()
            .tenant_by_slug(slug)
            .await
            .unwrap();
        let ts = self.state.store.tenant(t.id);
        let p = ts.get_project_by_slug(project).await.unwrap();
        ts.create_api_key(
            p.id,
            &forge_store::ApiKeyInput {
                name: "agent".into(),
                tools: None,
                expires_at: None,
            },
            Some("test"),
            None,
        )
        .await
        .unwrap()
        .1
    }

    /// Lets tenant `slug` take access keys on its MCP endpoints, as
    /// tenants from before the method switches do (new tenants start with
    /// keys off).
    pub async fn allow_keys(&self, slug: &str) {
        let op = self.state.store.operator();
        let t = op.tenant_by_slug(slug).await.unwrap();
        let mut policy = t.policy.clone();
        policy.inbound.api_key = true;
        op.update_tenant(
            t.id,
            &forge_store::TenantPatch {
                policy: Some(policy),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        self.state
            .store
            .tenant(t.id)
            .set_inbound_choice(&forge_core::InboundChoice::all_on())
            .await
            .unwrap();
    }

    /// An MCP client on `mcp.test/t/<tenant>/mcp/<project>`.
    pub async fn connect(&self, tenant: &str, project: &str, key: &str) -> Client {
        self.connect_host(&format!("{BASE}/t/{tenant}"), project, key)
            .await
    }

    /// An MCP client for `project` on any host (a custom domain).
    pub async fn connect_host(&self, host: &str, project: &str, key: &str) -> Client {
        let host = host.to_owned();
        let config = StreamableHttpClientTransportConfig::with_uri(
            self.url(&host, &format!("/mcp/{project}")),
        )
        .auth_header(key);
        ().serve(StreamableHttpClientTransport::with_client(
            self.http(&host),
            config,
        ))
        .await
        .unwrap()
    }
}

/// A tool call's error flag and text.
pub async fn call(c: &Client, tool: &str) -> (bool, String) {
    let r = c
        .call_tool(rmcp::model::CallToolRequestParams::new(tool.to_owned()))
        .await
        .unwrap();
    let text = r
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<String>();
    (r.is_error == Some(true), text)
}

/// The first call waiting for approval in the tenant.
pub async fn waiting_approval(ts: &forge_store::TenantStore) -> uuid::Uuid {
    for _ in 0..100 {
        if let Some(a) = ts.list_approvals(None).await.unwrap().pop() {
            return a.id;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("no call is waiting");
}

pub async fn approve(ts: &forge_store::TenantStore, id: uuid::Uuid) {
    let yes = forge_core::ApprovalDecision::Approved;
    assert!(ts.decide_approval(id, yes, "ann@acme.test").await.unwrap());
}
