//! Hosted mode (`serve --mode hosted`): many tenants on one Postgres
//! database. Headless in Phase 1: MCP endpoints and the operator API only,
//! no web UI, `/api` or OAuth endpoints.

pub mod limits;
pub mod mcp;
pub mod operator_api;
pub mod resolve;
pub mod startup;
pub mod templates;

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
}

/// Validated hosted settings.
#[derive(Clone)]
pub struct HostedConfig {
    /// Lower-case, no trailing dot.
    pub base_domain: String,
    pub public_scheme: String,
    pub bootstrap_token: Option<String>,
    pub purge_grace: Duration,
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
    /// MCP services per tenant and project.
    pub mcp: Arc<mcp::HostedMcp>,
    /// Request and tool-call rates and concurrency per tenant.
    pub limits: Arc<forge_hosted::limits::TenantLimits>,
    /// Template rollouts in progress.
    pub rollouts: Arc<templates::rollout::Rollouts>,
}

/// Everything hosted mode serves; any other path is 404.
pub fn router(state: HostedState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/livez", get(livez))
        .route("/mcp/{slug}", any(mcp::handle_subdomain))
        .route("/t/{tenant}/mcp/{slug}", any(mcp::handle_path))
        .nest("/operator/v1", operator_api::router())
        .fallback(not_found)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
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

async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not_found", "no such endpoint")
}

/// The process is up (no dependencies checked).
async fn livez() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

/// The database answers.
async fn healthz(State(state): State<HostedState>) -> Response {
    match state.store.ping().await {
        Ok(()) => Json(json!({ "status": "ok" })).into_response(),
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

/// How often deleted tenants past their grace period are purged.
const PURGE_EVERY: Duration = Duration::from_secs(3600);

fn spawn_purger(state: &HostedState) {
    let (op, grace, stop) = (
        state.store.operator(),
        state.cfg.purge_grace,
        state.shutdown.clone(),
    );
    tokio::spawn(async move {
        loop {
            match op.purge_deleted(grace).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(tenants = n, "purged deleted tenants"),
                Err(e) => tracing::error!(error = %e, "could not purge deleted tenants"),
            }
            tokio::select! {
                () = stop.cancelled() => break,
                () = tokio::time::sleep(PURGE_EVERY) => {}
            }
        }
    });
}

/// Serves hosted mode on `listener` until `shutdown` resolves.
pub async fn serve(
    listener: TcpListener,
    state: HostedState,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let token = state.shutdown.clone();
    let pending = state.exec.approvals.clone();
    spawn_purger(&state);
    templates::rollout::catch_up(&state);
    let app = router(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.await;
            token.cancel();
            pending.cancel_all();
        })
        .await
}
