//! Hosted mode (`serve` with a database, or `--mode hosted`): many tenants on one Postgres
//! database. No web UI yet: MCP endpoints, the operator API, sign-in and
//! the per-tenant OAuth server, with small server-rendered pages.

pub mod approvals;
mod auth_assets;
pub mod branding;
pub mod builder_api;
pub mod change_password;
pub mod connections;
pub mod domains;
pub mod external_as;
pub mod home;
pub mod identity;
pub mod jobs;
pub mod limits;
mod login;
pub mod managed_projects;
pub mod mcp;
pub mod metrics;
pub mod my_projects;
pub mod oauth;
pub mod operator_api;
mod operator_auth;
pub(crate) mod pages;
pub mod people_api;
pub mod portal_api;
pub mod resolve;
pub mod self_service;
mod sessions;
pub mod signin;
pub mod startup;
pub mod state_file;
pub mod telemetry;
pub mod templates;
mod tokens_api;
mod ui;
mod usage_api;
pub mod webhooks;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use clap::Args;
use forge_hosted::dek::DekCache;
use forge_hosted::secrets::SealedSecretResolver;
use forge_mcp::{ChangeBus, Executors};
use forge_store::Store;
use serde_json::json;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower_http::trace::TraceLayer;

/// What a node does: serve requests, run background jobs, or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Role {
    /// Requests and jobs (one-node deployments).
    #[default]
    All,
    /// Requests only.
    Api,
    /// Jobs only; serves just `/healthz` and `/livez`.
    Worker,
}

/// Settings only hosted mode reads.
#[derive(Debug, Clone, Default, Args)]
pub struct HostedArgs {
    /// Postgres URL for the app role (row-level security applies).
    #[arg(long, env = "MCP_FORGE_DATABASE_URL", hide_env_values = true)]
    pub database_url: Option<String>,
    /// Postgres URL for the operator role (bypasses row-level security).
    #[arg(long, env = "MCP_FORGE_OPERATOR_DATABASE_URL", hide_env_values = true)]
    pub operator_database_url: Option<String>,
    /// Tenants are served at `{tenant}.{base domain}`.
    #[arg(long, env = "MCP_FORGE_BASE_DOMAIN")]
    pub base_domain: Option<String>,
    /// Key-encryption key: `local:/path/to/keyfile` or `aws-kms:<key arn>`.
    #[arg(long, env = "MCP_FORGE_KMS")]
    pub kms: Option<String>,
    /// KEKs replaced by `MCP_FORGE_KMS` (comma-separated, same forms), kept
    /// for unwrapping until every tenant key is rewrapped.
    #[arg(long, env = "MCP_FORGE_KMS_PREVIOUS", value_delimiter = ',')]
    pub kms_previous: Vec<String>,
    /// Scheme of the public URLs shown to tenants.
    #[arg(long, env = "MCP_FORGE_PUBLIC_SCHEME", default_value = "https", value_parser = ["https", "http"])]
    pub public_scheme: String,
    /// A token with every operator scope, for creating the first real
    /// operator token. Environment only: flags show up in process lists.
    #[arg(
        long,
        env = "MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN",
        hide = true,
        hide_env_values = true
    )]
    pub bootstrap_token: Option<String>,
    /// Days a deleted tenant's data is kept before it is purged.
    #[arg(long, env = "MCP_FORGE_PURGE_GRACE_DAYS", default_value_t = 30)]
    pub purge_grace_days: u32,
    /// Days of tool calls kept; older whole months are dropped.
    #[arg(long, env = "MCP_FORGE_CALL_LOG_RETENTION_DAYS", default_value_t = 30)]
    pub call_log_retention_days: u32,
    /// The operator's OpenID Connect provider, for signing people in.
    #[arg(long, env = "MCP_FORGE_OIDC_ISSUER")]
    pub oidc_issuer: Option<String>,
    #[arg(long, env = "MCP_FORGE_OIDC_CLIENT_ID")]
    pub oidc_client_id: Option<String>,
    /// Environment only: flags show up in process lists.
    #[arg(
        long,
        env = "MCP_FORGE_OIDC_CLIENT_SECRET",
        hide = true,
        hide_env_values = true
    )]
    pub oidc_client_secret: Option<String>,
    /// Scopes asked for at sign-in (default `openid email profile`).
    #[arg(long, env = "MCP_FORGE_OIDC_SCOPES")]
    pub oidc_scopes: Option<String>,
    /// Proxies in front of mcp-forge whose `X-Forwarded-For` is believed
    /// (comma-separated addresses), for per-client rate limits.
    #[arg(long, env = "MCP_FORGE_TRUSTED_PROXIES", value_delimiter = ',')]
    pub trusted_proxies: Vec<std::net::IpAddr>,
    /// Which pages to serve: the tenant portal on tenant sites, the
    /// operator console on the base domain, or neither.
    #[arg(
        long,
        env = "MCP_FORGE_UI",
        default_value = "portal",
        value_parser = ["portal", "console+portal", "none"]
    )]
    pub ui: String,
    /// Redis for running several nodes as one (shared limits, change
    /// fan-out, MCP sessions). Without it each node keeps its own.
    #[arg(long, env = "MCP_FORGE_REDIS_URL", hide_env_values = true)]
    pub redis_url: Option<String>,
    /// `all` (default), `api` or `worker`. Jobs run on `all` and `worker`
    /// nodes, each on one node at a time.
    #[arg(long, env = "MCP_FORGE_ROLE", value_enum, default_value_t = Role::All)]
    pub role: Role,
    /// Where to serve Prometheus `/metrics` (e.g. `0.0.0.0:9464`); off when
    /// unset. Never on the public listener.
    #[arg(long, env = "MCP_FORGE_METRICS_BIND")]
    pub metrics_bind: Option<std::net::SocketAddr>,
    /// DNS-over-HTTPS resolver (JSON API) used to verify custom domains.
    #[arg(long, env = "MCP_FORGE_DOH_URL")]
    pub doh_url: Option<String>,
    /// User-Agent on every upstream request (default `mcp-forge/{version}`).
    #[arg(long, env = "MCP_FORGE_USER_AGENT")]
    pub user_agent: Option<String>,
    /// An external authorization server whose JWTs MCP clients may present
    /// (its `iss`). Off when unset.
    #[arg(long, env = "MCP_FORGE_EXTERNAL_AS_ISSUER")]
    pub external_as_issuer: Option<String>,
    /// Its key set; default `{issuer}/.well-known/jwks.json`.
    #[arg(long, env = "MCP_FORGE_EXTERNAL_AS_JWKS_URL")]
    pub external_as_jwks_url: Option<String>,
    /// The claim naming the tenant slug (default `tenant`).
    #[arg(long, env = "MCP_FORGE_EXTERNAL_AS_TENANT_CLAIM")]
    pub external_as_tenant_claim: Option<String>,
    /// The claim holding the person's email (default `email`).
    #[arg(long, env = "MCP_FORGE_EXTERNAL_AS_EMAIL_CLAIM")]
    pub external_as_email_claim: Option<String>,
    /// The tenant an upgraded self-hosted install became: the base domain's
    /// `/mcp/{project}` serves its projects, so old client URLs keep working.
    #[arg(long, env = "MCP_FORGE_DEFAULT_TENANT")]
    pub default_tenant: Option<String>,
}

/// Validated hosted settings.
#[derive(Clone)]
pub struct HostedConfig {
    /// Lower-case, no trailing dot.
    pub base_domain: String,
    pub public_scheme: String,
    pub bootstrap_token: Option<String>,
    pub purge_grace: Duration,
    pub call_log_retention: Duration,
    pub trusted_proxies: Vec<std::net::IpAddr>,
    /// Serve the tenant portal on tenant sites.
    pub portal: bool,
    /// Serve the operator console on the base domain.
    pub console: bool,
    pub role: Role,
    pub metrics_bind: Option<std::net::SocketAddr>,
    /// DNS-over-HTTPS JSON endpoint for custom-domain checks.
    pub doh_url: String,
    /// Sent upstream as the User-Agent.
    pub user_agent: String,
    pub external_as: Option<external_as::ExternalAsConfig>,
    /// See [`HostedArgs::default_tenant`]; at `serve` it names the home
    /// tenant (see [`home::ensure_home`]).
    pub default_tenant: Option<String>,
    /// Whether `default_tenant` is the built-in "My projects" tenant rather
    /// than an upgraded install's: `/` then opens the console.
    pub home_builtin: bool,
}

impl std::fmt::Debug for HostedConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostedConfig")
            .field("base_domain", &self.base_domain)
            .field("public_scheme", &self.public_scheme)
            .field(
                "bootstrap_token",
                &self.bootstrap_token.as_ref().map(|_| "<set>"),
            )
            .field("purge_grace", &self.purge_grace)
            .field("call_log_retention", &self.call_log_retention)
            .field("trusted_proxies", &self.trusted_proxies)
            .field("portal", &self.portal)
            .field("console", &self.console)
            .field("role", &self.role)
            .finish()
    }
}

#[derive(Clone)]
pub struct HostedState {
    pub store: Store,
    /// Private-network egress always blocked; file databases refused.
    pub exec: Executors,
    pub changes: ChangeBus,
    pub deks: Arc<DekCache>,
    pub secrets: Arc<SealedSecretResolver>,
    pub cfg: Arc<HostedConfig>,
    pub shutdown: CancellationToken,
    /// The call log's batch writer; it finishes after `shutdown`.
    pub call_writer: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// MCP services per tenant and project.
    pub mcp: Arc<mcp::HostedMcp>,
    /// Request and tool-call rates and concurrency per tenant.
    pub limits: Arc<forge_hosted::limits::TenantLimits>,
    /// Template rollouts in progress.
    pub rollouts: Arc<templates::rollout::Rollouts>,
    /// The operator's identity provider; without it only embed links sign
    /// people in.
    pub oidc: Option<Arc<signin::Oidc>>,
    /// Shared state across nodes, when `MCP_FORGE_REDIS_URL` is set.
    pub redis: Option<forge_hosted::redis::Redis>,
    /// This process, among the nodes sharing Redis.
    pub node_id: String,
    /// `/oauth/register` rate limits.
    pub register_limits: Arc<oauth::RegisterLimits>,
    /// Operator-issued password reset links, per tenant.
    pub reset_links: Arc<limits::WindowLimit>,
    /// Password sign-in attempts per client address and per login.
    pub sign_in_limits: Arc<limits::SignInLimits>,
    /// Sends operator webhooks (private addresses refused).
    pub webhooks: Arc<webhooks::WebhookSender>,
    /// Signs identity assertions; its keys are the public JWKS.
    pub signer: Arc<forge_hosted::identity::Signer>,
    /// Which tenant each verified custom domain serves.
    pub domains: Arc<domains::Domains>,
    /// The operator's own authorization server, when configured.
    pub external_as: Option<Arc<external_as::ExternalAs>>,
}

/// Everything hosted mode serves; any other path is 404.
pub fn router(state: HostedState) -> Router {
    if state.cfg.role == Role::Worker {
        return Router::new()
            .route("/healthz", get(healthz))
            .route("/livez", get(livez))
            .fallback(not_found)
            .with_state(state);
    }
    let audit = axum::middleware::from_fn_with_state(state.clone(), people_api::audit_layer);
    let audit_portal = axum::middleware::from_fn_with_state(state.clone(), portal_api::audit_layer);
    let app = if state.cfg.console {
        operator_auth::router()
    } else {
        Router::new()
    };
    app.route("/healthz", get(healthz))
        .route("/livez", get(livez))
        .route("/mcp/{slug}", any(mcp::handle_subdomain))
        .route("/t/{tenant}/mcp/{slug}", any(mcp::handle_path))
        .nest(
            "/operator/v1",
            operator_api::router()
                .nest("/tenants/{tenant}/api", builder_api::router(&state))
                .route_layer(audit),
        )
        .merge(auth_assets::router())
        .merge(login::router())
        .merge(change_password::router())
        .merge(signin::router())
        .merge(oauth::router())
        .merge(identity::public_router())
        .merge(domains::internal_router())
        .merge(branding::public_router())
        .merge(ui::router())
        .merge(
            portal_api::router()
                .merge(approvals::portal_router())
                .merge(connections::router())
                .merge(domains::portal_router())
                .merge(branding::portal_router())
                .merge(self_service::router())
                .merge(identity::portal_router())
                .route_layer(audit_portal),
        )
        .route_layer(axum::middleware::from_fn(metrics::count_request))
        .fallback(ui::fallback)
        .layer(TraceLayer::new_for_http().make_span_with(request_span))
        .with_state(state)
}

/// The tenant's public origin with subdomain routing.
pub fn public_origin(cfg: &HostedConfig, tenant_slug: &str) -> String {
    format!("{}://{tenant_slug}.{}", cfg.public_scheme, cfg.base_domain)
}

/// How a request reached a tenant: its subdomain, `/t/{tenant}` on the base
/// domain, or one of its verified custom domains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    Subdomain,
    Path,
    Custom(String),
}

impl Via {
    /// The tenant's origin as reached this way.
    pub fn origin(&self, cfg: &HostedConfig, tenant_slug: &str) -> String {
        match self {
            Via::Subdomain => public_origin(cfg, tenant_slug),
            Via::Path => path_origin(cfg, tenant_slug),
            Via::Custom(d) => format!("{}://{d}", cfg.public_scheme),
        }
    }
}

/// Where links and endpoints for a tenant should point: its first
/// verified custom domain (independent of the subdomain switch), else its
/// subdomain when that is on, else its path on the base domain.
pub async fn canonical_origin(s: &HostedState, tenant: &forge_core::Tenant) -> String {
    origin_of(&s.store, &s.cfg, tenant).await
}

async fn origin_of(store: &Store, cfg: &HostedConfig, tenant: &forge_core::Tenant) -> String {
    let fallback = || tenant_origin(cfg, tenant);
    match store.operator().primary_domain(tenant.id).await {
        Ok(Some(d)) => format!("{}://{d}", cfg.public_scheme),
        Ok(None) => fallback(),
        Err(e) => {
            tracing::error!(error = %e, "looking up a tenant's custom domain");
            fallback()
        }
    }
}

/// Where a credential link for a tenant should point (see [`canonical_origin`]).
pub async fn link_origin(s: &HostedState, tenant: &forge_core::Tenant) -> String {
    canonical_origin(s, tenant).await
}

/// The tenant's own origin on the base domain: its subdomain when that is
/// on, else its path.
pub fn tenant_origin(cfg: &HostedConfig, tenant: &forge_core::Tenant) -> String {
    if tenant.subdomain_enabled {
        public_origin(cfg, &tenant.slug)
    } else {
        path_origin(cfg, &tenant.slug)
    }
}

/// The tenant's public origin with path routing (`/t/{tenant}` on the base domain).
pub fn path_origin(cfg: &HostedConfig, tenant_slug: &str) -> String {
    format!(
        "{}://{}/t/{tenant_slug}",
        cfg.public_scheme, cfg.base_domain
    )
}

/// `p` when it is a path on this host: one leading `/`, not `//` or `/\`
/// (also once percent-decoded), no control characters. Anything else
/// could send the browser to another site.
pub fn safe_path(p: &str) -> Option<&str> {
    let decoded: String =
        url::form_urlencoded::parse(format!("x={}", p.replace('+', "%2B")).as_bytes())
            .next()
            .map(|(_, v)| v.into_owned())?;
    let ok = |s: &str| {
        s.starts_with('/')
            && !s.starts_with("//")
            && !s.starts_with("/\\")
            && !s.chars().any(|c| c.is_control())
            && s.len() <= 2048
    };
    (ok(p) && ok(&decoded)).then_some(p)
}

/// A JSON error body in the shape the rest of the API uses.
pub(crate) fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({ "error": {
            "code": code,
            "message": message.into(),
            "type": format!("https://mcp-forge.dev/errors/{code}"),
        } })),
    )
        .into_response()
}

/// Each request's tracing span: method and path. The query is left out:
/// it can carry one-time link tokens (`/auth/link?token=`).
fn request_span<B>(req: &axum::http::Request<B>) -> tracing::Span {
    tracing::debug_span!(
        "request",
        method = %req.method(),
        path = %logged_path(req.uri()),
        version = ?req.version(),
    )
}

/// What the request span shows of `uri`.
fn logged_path(uri: &axum::http::Uri) -> &str {
    uri.path()
}

async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not_found", "no such endpoint")
}

/// The process is up (no dependencies checked).
async fn livez() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

/// The database answers (and how Redis is).
async fn healthz(State(state): State<HostedState>) -> Response {
    // Redis away is degraded, not down: nodes fall back to their own limits.
    let redis = match &state.redis {
        None => "off",
        Some(r) => r.health().await.as_str(),
    };
    match state.store.ping().await {
        Ok(()) => Json(json!({ "status": "ok", "redis": redis })).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "health check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "status": "error", "error": "database unavailable" })),
            )
                .into_response()
        }
    }
}

/// Serves hosted mode on `listener` until `shutdown` resolves.
pub async fn serve(
    listener: TcpListener,
    state: HostedState,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let token = state.shutdown.clone();
    let pending = state.exec.approvals.clone();
    if state.cfg.role != Role::Api {
        jobs::spawn(&state);
    }
    if let Some(addr) = state.cfg.metrics_bind {
        metrics::spawn(TcpListener::bind(addr).await?, state.clone());
        tracing::info!(%addr, "serving /metrics");
    }
    let writer = state.call_writer.clone();
    let app = router(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.await;
            token.cancel();
            pending.cancel_all();
        })
        .await;
    // Calls still queued for the log are written before the process exits.
    let handle = writer.lock().expect("call writer poisoned").take();
    if let Some(h) = handle {
        if tokio::time::timeout(CALL_DRAIN, h).await.is_err() {
            tracing::warn!("the call log writer didn't finish in time; some calls may be missing");
        }
    }
    served
}

/// How long shutdown waits for queued call rows to be written.
const CALL_DRAIN: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(test)]
mod span_tests {
    use super::logged_path;

    #[test]
    fn logged_path_leaves_out_link_tokens() {
        for (uri, want) in [
            ("/auth/link?token=mcpl_secret123", "/auth/link"),
            (
                "https://acme.example.com/auth/embed?token=emb_secret123&next=/",
                "/auth/embed",
            ),
            ("/portal/api/session", "/portal/api/session"),
        ] {
            let uri: axum::http::Uri = uri.parse().unwrap();
            let got = logged_path(&uri);
            assert_eq!(got, want);
            assert!(!got.contains("secret123"), "{got}");
        }
    }
}
