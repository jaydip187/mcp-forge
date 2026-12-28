//! Hosted startup: refuses settings that would be unsafe, then builds the
//! state.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use forge_hosted::dek::{DekCache, DEK_TTL};
use forge_hosted::keys::key_provider_from_env;
use forge_hosted::secrets::SealedSecretResolver;
use forge_mcp::{ChangeBus, Executors};
use forge_store::Store;
use tokio_util::sync::CancellationToken;

use super::{HostedArgs, HostedConfig, HostedState};
use crate::security::MIN_TOKEN_LEN;

/// Call rows waiting to be written; more are left out of the log.
const CALL_QUEUE: usize = 10_000;

fn required<'a>(v: &'a Option<String>, var: &str, what: &str) -> anyhow::Result<&'a str> {
    match v.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Ok(s),
        _ => bail!("hosted mode needs {var}: {what}"),
    }
}

/// Settings that don't need the database.
pub fn config(args: &HostedArgs) -> anyhow::Result<HostedConfig> {
    required(
        &args.kms,
        "MCP_FORGE_KMS",
        "local:/path/to/keyfile or aws-kms:<key arn>",
    )?;
    let base = required(
        &args.base_domain,
        "MCP_FORGE_BASE_DOMAIN",
        "the domain tenants are served under",
    )?
    .trim_end_matches('.')
    .to_ascii_lowercase();
    if base.contains("://") || base.contains('/') || base.contains(':') {
        bail!("MCP_FORGE_BASE_DOMAIN must be a bare host name, like mcp.example.com");
    }
    if let Some(t) = &args.bootstrap_token {
        if t.len() < MIN_TOKEN_LEN {
            bail!("MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN must be at least {MIN_TOKEN_LEN} characters");
        }
    }
    Ok(HostedConfig {
        base_domain: base,
        public_scheme: args.public_scheme.clone(),
        bootstrap_token: args.bootstrap_token.clone(),
        purge_grace: Duration::from_secs(u64::from(args.purge_grace_days) * 86_400),
        call_log_retention: Duration::from_secs(u64::from(args.call_log_retention_days) * 86_400),
        trusted_proxies: args.trusted_proxies.clone(),
        portal: args.ui != "none",
        console: args.ui == "console+portal",
        role: args.role,
        metrics_bind: args.metrics_bind,
        doh_url: args
            .doh_url
            .clone()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| super::domains::DEFAULT_DOH_URL.into()),
        user_agent: args
            .user_agent
            .clone()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| forge_exec_http::DEFAULT_USER_AGENT.into()),
        external_as: external_as_config(args)?,
        default_tenant: args.default_tenant.clone(),
        home_builtin: false,
    })
}

fn external_as_config(
    args: &HostedArgs,
) -> anyhow::Result<Option<super::external_as::ExternalAsConfig>> {
    let set = |v: &Option<String>| v.clone().filter(|s| !s.trim().is_empty());
    let Some(issuer) = set(&args.external_as_issuer) else {
        return Ok(None);
    };
    let issuer = issuer.trim_end_matches('/').to_owned();
    let jwks_url = set(&args.external_as_jwks_url)
        .unwrap_or_else(|| format!("{issuer}/.well-known/jwks.json"));
    url::Url::parse(&jwks_url)
        .map_err(|e| anyhow::anyhow!("MCP_FORGE_EXTERNAL_AS_JWKS_URL: {e}"))?;
    Ok(Some(super::external_as::ExternalAsConfig {
        issuer,
        jwks_url,
        tenant_claim: set(&args.external_as_tenant_claim).unwrap_or_else(|| "tenant".into()),
        email_claim: set(&args.external_as_email_claim).unwrap_or_else(|| "email".into()),
    }))
}

/// Checks the database roles and schema.
pub async fn check(store: &Store) -> anyhow::Result<()> {
    let roles = store
        .pg_role_check()
        .await
        .context("checking database roles")?;
    if !roles.migrated {
        bail!("the database has no mcp-forge schema; run `mcp-forge migrate` first");
    }
    if roles.app_bypasses_rls {
        bail!(
            "the MCP_FORGE_DATABASE_URL role bypasses row-level security, so tenants wouldn't be \
             isolated; connect it as a role with NOBYPASSRLS (forge_app)"
        );
    }
    if !roles.operator_bypasses_rls {
        bail!("the MCP_FORGE_OPERATOR_DATABASE_URL role must have BYPASSRLS (forge_operator)");
    }
    Ok(())
}

/// Validates everything and builds the hosted state.
pub async fn prepare(args: &HostedArgs) -> anyhow::Result<HostedState> {
    let cfg = config(args)?;
    let app_url = required(
        &args.database_url,
        "MCP_FORGE_DATABASE_URL",
        "the app role's Postgres URL",
    )?;
    let op_url = required(
        &args.operator_database_url,
        "MCP_FORGE_OPERATOR_DATABASE_URL",
        "the operator role's Postgres URL",
    )?;
    let mut previous = Vec::new();
    for spec in args.kms_previous.iter().filter(|s| !s.trim().is_empty()) {
        previous.push(
            key_provider_from_env(spec.trim())
                .map_err(|e| anyhow::anyhow!("MCP_FORGE_KMS_PREVIOUS: {e}"))?,
        );
    }
    let current = key_provider_from_env(args.kms.as_deref().unwrap_or_default())
        .map_err(anyhow::Error::msg)?;
    let provider: Arc<dyn forge_hosted::keys::KeyProvider> =
        Arc::new(forge_hosted::keys::Metered(if previous.is_empty() {
            current
        } else {
            Arc::new(forge_hosted::keys::WithPrevious { current, previous })
        }));
    // Fail now, not on the first secret: wrap and unwrap a throwaway key.
    let probe = forge_hosted::random_key();
    let (wrapped, id) = provider
        .wrap(&probe[..])
        .await
        .map_err(|e| anyhow::anyhow!("the key-encryption key doesn't work: {e}"))?;
    let back = provider
        .unwrap(&wrapped, &id)
        .await
        .map_err(|e| anyhow::anyhow!("the key-encryption key doesn't work: {e}"))?;
    if back[..] != probe[..] {
        bail!("the key-encryption key doesn't work: unwrapping gave a different key");
    }
    let store = Store::open_pg(app_url, op_url)
        .await
        .context("connecting to Postgres")?;
    check(&store).await?;
    let signer = Arc::new(forge_hosted::identity::Signer::new(
        store.operator(),
        provider.clone(),
        format!("{}://{}", cfg.public_scheme, cfg.base_domain),
    ));
    let deks = Arc::new(DekCache::new(provider, store.operator(), DEK_TTL));
    let secrets = Arc::new(SealedSecretResolver::new(store.clone(), deks.clone()));
    let node_id = format!("n{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let redis = match &args.redis_url {
        None => {
            tracing::warn!(
                "MCP_FORGE_REDIS_URL is not set: limits, tool-change notices and MCP sessions are per node; run one node or set it"
            );
            None
        }
        Some(u) => Some(
            forge_hosted::redis::Redis::connect(u, &node_id)
                .context("MCP_FORGE_REDIS_URL isn't a Redis URL")?,
        ),
    };
    let mut limits = forge_hosted::limits::TenantLimits::default();
    if let Some(r) = &redis {
        limits = limits.with_redis(r.clone());
    }
    let limits = Arc::new(limits);
    let gate = Arc::new(super::limits::HostedGate::new(
        store.clone(),
        limits.clone(),
    ));
    let oidc = match (&args.oidc_issuer, &args.oidc_client_id, &args.oidc_client_secret) {
        (None, None, None) => None,
        (Some(i), Some(c), Some(sec)) => Some(Arc::new(
            super::signin::Oidc::discover(
                i,
                c,
                sec,
                args.oidc_scopes.as_deref().unwrap_or("openid email profile"),
            )
            .await
            .context("setting up OIDC sign-in (MCP_FORGE_OIDC_ISSUER)")?,
        )),
        _ => bail!(
            "OIDC sign-in needs MCP_FORGE_OIDC_ISSUER, MCP_FORGE_OIDC_CLIENT_ID and MCP_FORGE_OIDC_CLIENT_SECRET together"
        ),
    };
    let changes = ChangeBus::new();
    let shutdown = CancellationToken::new();
    // Tool calls are logged in batches, off the request path.
    let (sink, queue) = forge_store::CallSink::new(CALL_QUEUE);
    store.set_call_sink(sink);
    // The queue outlives a crash: only the rows being written are lost.
    let queue = Arc::new(tokio::sync::Mutex::new(queue));
    let (op, stop) = (store.operator(), shutdown.clone());
    let call_writer = crate::faults::supervised_after(
        "call-log",
        shutdown.clone(),
        std::time::Duration::ZERO,
        move || {
            let (op, queue, stop) = (op.clone(), queue.clone(), stop.clone());
            async move {
                let mut queue = queue.lock().await;
                forge_store::write_calls(op, &mut queue, stop.cancelled_owned()).await;
            }
        },
    );
    if let Some(r) = &redis {
        // Changes made here reach sessions on other nodes, and theirs ours.
        let out = r.clone();
        changes.set_publisher(Arc::new(move |project| out.publish_change(project)));
        let bus = changes.clone();
        r.listen_changes(move |project| bus.notify_local(project), shutdown.clone());
    }
    let external_as = cfg
        .external_as
        .clone()
        .map(|c| Arc::new(super::external_as::ExternalAs::new(c)));
    let mut exec = Executors::hosted(secrets.clone())
        .with_gate(gate)
        .with_identity(signer.clone())
        .with_tokens(Arc::new(forge_hosted::tokens::PersonTokens::new(
            deks.clone(),
        )))
        .with_user_agent(&cfg.user_agent)
        .map_err(|e| anyhow::anyhow!("MCP_FORGE_USER_AGENT: {e}"))?;
    let cfg = Arc::new(cfg);
    exec.approvals = forge_mcp::approvals::Approvals::shared(Arc::new(
        super::approvals::PgApprovals::new(store.clone(), cfg.clone()),
    ));
    Ok(HostedState {
        oidc,
        redis,
        node_id,
        register_limits: Arc::default(),
        reset_links: Arc::new(super::limits::WindowLimit::new(
            super::operator_api::RESETS_PER_HOUR,
            std::time::Duration::from_secs(3600),
        )),
        sign_in_limits: Arc::default(),
        webhooks: Arc::new(super::webhooks::WebhookSender::guarded()),
        signer: signer.clone(),
        exec,
        limits,
        store,
        changes,
        deks,
        secrets,
        cfg,
        shutdown,
        call_writer: Arc::new(std::sync::Mutex::new(Some(call_writer))),
        mcp: Arc::default(),
        rollouts: Arc::default(),
        external_as,
        client_docs: None,
        domains: Arc::default(),
        brand: Arc::default(),
    })
}
