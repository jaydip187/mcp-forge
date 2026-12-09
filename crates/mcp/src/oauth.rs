//! Runs HTTP tools whose auth config uses OAuth2: gets an access token
//! (cached; refreshed from the stored refresh token for the authorization
//! code flow) and retries once with a fresh token when the upstream says 401.

use chrono::Utc;
use forge_core::{AuthConfig, AuthKind, HttpSpec};
use forge_exec_http::oauth::usable;
use forge_exec_http::{ExecError, HttpExecutor, HttpOutcome};
use forge_store::{OAuthToken, TenantStore};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::Executors;

/// Who a token is for: the signed-in person (hosted per-person
/// connections, token exchange) and the tool asking.
#[derive(Debug, Clone, Copy)]
pub struct Who<'a> {
    pub person: Option<&'a crate::Person>,
    pub tool: &'a str,
}

impl Who<'_> {
    fn id(&self) -> Option<Uuid> {
        self.person.and_then(crate::Person::identity_id)
    }

    /// The person, who must be one that signs in: per-person upstream
    /// tokens and token exchange need an identity, which a user's key
    /// doesn't have.
    fn signed_in(&self) -> Result<(&crate::Person, Uuid), ExecError> {
        let p = self
            .person
            .ok_or_else(|| ExecError::Config(crate::needs_person_error(self.tool)))?;
        let id = p
            .identity_id()
            .ok_or_else(|| ExecError::Config(crate::key_user_error(self.tool)))?;
        Ok((p, id))
    }
}

fn store_error(e: forge_store::StoreError) -> ExecError {
    tracing::error!(error = %e, "store error while getting an OAuth token");
    ExecError::Config("internal error reading OAuth tokens; see server logs".into())
}

/// An access token for `cfg`. With `stale` (a token the upstream rejected),
/// a fresh one is fetched unless someone already did.
pub async fn access_token(
    store: &TenantStore,
    exec: &Executors,
    cfg: &AuthConfig,
    who: Who<'_>,
    stale: Option<&str>,
) -> Result<String, ExecError> {
    let http = &exec.http;
    match &cfg.kind {
        AuthKind::OAuth2ClientCredentials { .. } => {
            http.tokens()
                .get_or_fetch(cfg, stale, || async {
                    let t = http.client_credentials_token(cfg).await?;
                    Ok((t.access_token, t.expires_at))
                })
                .await
        }
        AuthKind::OAuth2AuthorizationCode { .. } => {
            let vault = exec.tokens.as_ref();
            if vault.per_person() {
                let (_, person) = who.signed_in()?;
                // The vault is the truth across nodes: a disconnect or
                // reconnect elsewhere never reaches this node's cache, so a
                // usable stored token is used as is, and anything else drops
                // the cached copy before the (serialized) refresh.
                let stored = vault
                    .get(store, cfg.id, Some(person))
                    .await
                    .map_err(store_error)?;
                match stored {
                    Some(t)
                        if usable(t.expires_at, Utc::now())
                            && Some(t.access_token.as_str()) != stale =>
                    {
                        return Ok(t.access_token)
                    }
                    _ => http.tokens().drop_cached(cfg.id, person),
                }
            }
            http.tokens()
                .get_or_fetch_for(cfg, who.id(), stale, || async {
                    stored_or_refreshed(store, http, vault, cfg, who.id(), stale).await
                })
                .await
        }
        AuthKind::OAuth2TokenExchange {
            token_url,
            subject_audience,
            ..
        } => {
            let aud = subject_audience.as_deref().unwrap_or(token_url);
            // Checked before anything is signed or sent.
            if exec.identity.is_none() {
                return Err(crate::not_hosted());
            }
            let (person, _) = who.signed_in()?;
            let subject = crate::mint(exec, aud, 60, person, who.tool).await?;
            http.tokens()
                .get_or_fetch_for(cfg, who.id(), stale, || async {
                    let t = http.token_exchange(cfg, &subject).await?;
                    Ok((t.access_token, t.expires_at))
                })
                .await
        }
        _ => Err(ExecError::Config(format!(
            "auth config `{}` isn't an OAuth2 config",
            cfg.name
        ))),
    }
}

async fn stored_or_refreshed(
    store: &TenantStore,
    http: &HttpExecutor,
    vault: &dyn forge_store::TokenVault,
    cfg: &AuthConfig,
    person: Option<Uuid>,
    stale: Option<&str>,
) -> Result<(String, Option<chrono::DateTime<Utc>>), ExecError> {
    let reconnect = |why: &str| {
        let how = if vault.per_person() {
            "connect it from Connections in your workspace portal"
        } else {
            "open the project's Auth tab in mcp-forge and click Connect"
        };
        ExecError::Config(format!("auth config `{}` {why}: {how}", cfg.name))
    };
    let stored = vault
        .get(store, cfg.id, person)
        .await
        .map_err(store_error)?
        .ok_or_else(|| reconnect("isn't connected yet"))?;
    if usable(stored.expires_at, Utc::now()) && Some(stored.access_token.as_str()) != stale {
        return Ok((stored.access_token, stored.expires_at));
    }
    let Some(refresh) = stored.refresh_token.clone() else {
        return Err(reconnect("has an expired token and no refresh token"));
    };
    let fresh = http
        .refresh_oauth(cfg, &refresh)
        .await
        .map_err(|e| match e {
            // The provider refused the refresh token: only a new sign-in helps.
            ExecError::Config(m) if vault.per_person() => ExecError::Config(format!(
                "{m}. Connect it again from Connections in your workspace portal"
            )),
            ExecError::Config(m) => ExecError::Config(format!(
                "{m}. Reconnect it in mcp-forge (project → Auth → Connect)"
            )),
            other => other,
        })?;
    let token = OAuthToken {
        access_token: fresh.access_token,
        // Providers that don't rotate refresh tokens keep the old one valid.
        refresh_token: fresh.refresh_token.or(Some(refresh)),
        expires_at: fresh.expires_at,
        scope: fresh.scope.or(stored.scope),
        connected_at: stored.connected_at,
        connected_by: stored.connected_by,
    };
    vault
        .put(store, cfg.id, person, &token)
        .await
        .map_err(store_error)?;
    Ok((token.access_token, token.expires_at))
}

/// Executes with an OAuth token; a 401 gets one retry after fetching a fresh token.
pub async fn execute(
    store: &TenantStore,
    exec: &Executors,
    spec: &HttpSpec,
    cfg: &AuthConfig,
    who: Who<'_>,
    args: &Map<String, Value>,
) -> Result<HttpOutcome, ExecError> {
    let http = &exec.http;
    let token = access_token(store, exec, cfg, who, None).await?;
    let out = http.execute_with_token(spec, cfg, &token, args).await?;
    if out.status != 401 {
        return Ok(out);
    }
    // Retry even if the provider handed back the same string: it may have
    // re-activated it. One retry at most.
    let fresh = access_token(store, exec, cfg, who, Some(&token)).await?;
    tracing::info!(auth = %cfg.name, "upstream said 401; retrying with a fresh OAuth token");
    http.execute_with_token(spec, cfg, &fresh, args).await
}
