//! HTTP executor: turns a tool's IR plus agent arguments into an upstream
//! request, applies auth from secret references, and returns the response.
//!
//! Secret values are never logged or returned: they are redacted from the
//! reported URL, error messages and response bodies.

mod args;
pub mod egress;
pub mod graphql;
pub mod oauth;
mod secrets;
pub mod shape;

use std::sync::Arc;
use std::time::Duration;

use forge_core::{
    ApiKeyLocation, ArgTarget, AuthConfig, AuthKind, HttpMethod, HttpSpec, ParamLocation,
    SecretCtx, SecretResolver, ValidationErrors,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use reqwest::Url;
use serde_json::{Map, Value};

pub use args::encode_path_segment;
pub use forge_core::check_args;
pub use secrets::{DefaultSecretResolver, MapSecretResolver, KEYRING_SERVICE};

/// Upstream bodies larger than this are cut off and flagged `truncated`.
pub const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

/// Lower ceilings for the calls made inside [`with_call_limits`] (hosted
/// mode sets them per tenant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallLimits {
    pub max_timeout_ms: u32,
    pub max_response_bytes: usize,
    /// Hosts calls may reach, when the tenant has an allowlist.
    pub allowed_hosts: Option<forge_core::EgressRule>,
    /// What the tenant may do with databases now, whatever was allowed when
    /// its tools were saved.
    pub rights: forge_core::Capabilities,
}

/// Refuses `url` when the running call has an egress allowlist without
/// its host.
pub fn check_allowlist(url: &Url) -> Result<(), String> {
    let Some(rule) = call_limits().and_then(|l| l.allowed_hosts) else {
        return Ok(());
    };
    if rule.mode != forge_core::EgressMode::Allowlist {
        return Ok(());
    }
    let host = url
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if rule.allows(&host) {
        Ok(())
    } else {
        Err(format!(
            "destination not allowed: {host} isn't on this workspace's egress allowlist"
        ))
    }
}

tokio::task_local! {
    static CALL_LIMITS: CallLimits;
}

/// Runs `fut` with `limits` applied to every upstream call it makes.
pub async fn with_call_limits<F: std::future::Future>(limits: CallLimits, fut: F) -> F::Output {
    CALL_LIMITS.scope(limits, fut).await
}

/// The limits of the call running on this task, if any.
pub fn call_limits() -> Option<CallLimits> {
    CALL_LIMITS.try_with(|l| l.clone()).ok()
}
const REDACTED: &str = "[REDACTED]";

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    /// The agent's arguments are wrong; each error names the argument.
    #[error("invalid arguments: {0}")]
    InvalidArgs(ValidationErrors),
    /// The tool or its auth is misconfigured (e.g. secret not set).
    #[error("configuration error: {0}")]
    Config(String),
    /// The request could not be completed (connect, timeout, TLS…).
    #[error("request failed: {0}")]
    Request(String),
    /// A secret someone else than the caller's side manages can't be used;
    /// why is only logged.
    #[error("{}", forge_core::WAITING_ON_PROVIDER)]
    WaitingOnProvider,
}

/// What was sent and what came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpOutcome {
    pub method: String,
    /// Final request URL with secrets redacted.
    pub url: String,
    pub status: u16,
    pub content_type: Option<String>,
    pub body: String,
    /// True if the body exceeded [`MAX_RESPONSE_BYTES`] and was cut.
    pub truncated: bool,
}

impl HttpOutcome {
    pub fn is_success(&self) -> bool {
        (200..400).contains(&self.status)
    }

    pub fn status_line(&self) -> String {
        let reason = reqwest::StatusCode::from_u16(self.status)
            .ok()
            .and_then(|s| s.canonical_reason())
            .unwrap_or("");
        format!("{} {reason}", self.status).trim_end().to_owned()
    }
}

#[derive(Clone)]
pub struct HttpExecutor {
    client: reqwest::Client,
    secrets: Arc<dyn SecretResolver>,
    /// OAuth2 access tokens (shared by clones).
    tokens: oauth::TokenCache,
    egress: egress::EgressPolicy,
    user_agent: String,
}

/// The User-Agent sent upstream unless the operator sets another.
pub const DEFAULT_USER_AGENT: &str = concat!("mcp-forge/", env!("CARGO_PKG_VERSION"));

/// Whether to follow a redirect to `next`: only within the same host, so
/// credentials in custom headers never travel to a different origin, and
/// never to a forbidden IP literal when private egress is blocked.
/// `Ok(false)` = stop and return the redirect response; `Err` = fail.
fn redirect_allowed(
    first_host: Option<&str>,
    next: &Url,
    policy: egress::EgressPolicy,
) -> Result<bool, String> {
    egress::check_url(next, policy)?;
    check_allowlist(next)?;
    Ok(first_host == next.host_str())
}

impl HttpExecutor {
    pub fn new(secrets: Arc<dyn SecretResolver>) -> Self {
        Self::with_egress(secrets, egress::EgressPolicy::default())
    }

    /// An executor whose upstream requests follow `policy`.
    pub fn with_egress(secrets: Arc<dyn SecretResolver>, policy: egress::EgressPolicy) -> Self {
        Self::build(secrets, policy, DEFAULT_USER_AGENT)
    }

    /// The same executor sending `user_agent` upstream (an invalid header
    /// value is refused).
    pub fn with_user_agent(&self, user_agent: &str) -> Result<Self, String> {
        reqwest::header::HeaderValue::from_str(user_agent)
            .map_err(|_| format!("{user_agent:?} isn't a valid User-Agent"))?;
        Ok(Self::build(self.secrets(), self.egress, user_agent))
    }

    /// The User-Agent sent upstream.
    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    fn build(
        secrets: Arc<dyn SecretResolver>,
        policy: egress::EgressPolicy,
        user_agent: &str,
    ) -> Self {
        let redirects = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() > MAX_REDIRECTS {
                return attempt.error("too many redirects");
            }
            let first = attempt.previous().first().and_then(|u| u.host_str());
            match redirect_allowed(first, attempt.url(), policy) {
                Ok(true) => attempt.follow(),
                Ok(false) => attempt.stop(),
                Err(e) => attempt.error(e),
            }
        });
        let client = egress::client_builder(policy)
            .redirect(redirects)
            .user_agent(user_agent)
            .build()
            .expect("reqwest client config is checked");
        Self {
            client,
            secrets,
            tokens: oauth::TokenCache::default(),
            egress: policy,
            user_agent: user_agent.to_owned(),
        }
    }

    /// The resolver this executor reads secrets with.
    pub fn secrets(&self) -> Arc<dyn SecretResolver> {
        self.secrets.clone()
    }

    /// The outbound policy this executor enforces.
    pub fn egress(&self) -> egress::EgressPolicy {
        self.egress
    }

    pub fn tokens(&self) -> &oauth::TokenCache {
        &self.tokens
    }

    /// Executes `spec` with `args`. Upstream 4xx/5xx are returned as `Ok`
    /// outcomes; only argument, configuration and transport problems are `Err`.
    pub async fn execute(
        &self,
        spec: &HttpSpec,
        auth: Option<&AuthConfig>,
        args: &Map<String, Value>,
    ) -> Result<HttpOutcome, ExecError> {
        self.execute_inner(spec, auth, None, args).await
    }

    /// Like [`execute`](Self::execute) for OAuth2 configs (`token` is the
    /// access token, sent as a bearer token) and identity assertions
    /// (`token` is the signed JWT).
    pub async fn execute_with_token(
        &self,
        spec: &HttpSpec,
        auth: &AuthConfig,
        token: &str,
        args: &Map<String, Value>,
    ) -> Result<HttpOutcome, ExecError> {
        self.execute_inner(spec, Some(auth), Some(token), args)
            .await
    }

    async fn execute_inner(
        &self,
        spec: &HttpSpec,
        auth: Option<&AuthConfig>,
        oauth_token: Option<&str>,
        args: &Map<String, Value>,
    ) -> Result<HttpOutcome, ExecError> {
        let derived = spec.derive_input();
        check_args(&derived.bindings, &derived.schema, args).map_err(ExecError::InvalidArgs)?;

        // Collect (location, IR name, wire name, value): fixed values first,
        // then agent args. Path placeholders use the IR name; everything else
        // goes out under the wire name.
        let mut values: Vec<(ParamLocation, &str, &str, &Value)> = spec
            .params
            .iter()
            .filter_map(|p| {
                p.fixed_value
                    .as_ref()
                    .map(|v| (p.location, p.name.as_str(), p.wire(), v))
            })
            .collect();
        let mut whole_body: Option<&Value> = None;
        for b in &derived.bindings {
            let Some(v) = args.get(&b.arg).filter(|v| !v.is_null()) else {
                continue;
            };
            match &b.target {
                ArgTarget::Param {
                    location,
                    name,
                    wire,
                } => values.push((*location, name, wire, v)),
                ArgTarget::WholeBody => whole_body = Some(v),
                // SQL bindings never come from an HTTP spec.
                ArgTarget::SqlParam { .. } | ArgTarget::GraphqlVar { .. } => {}
            }
        }

        // Path.
        let mut path = spec.path_template.clone();
        for (loc, name, _, v) in &values {
            if *loc == ParamLocation::Path {
                let seg = encode_path_segment(&args::joined_value(v));
                path = path.replace(&format!("{{{name}}}"), &seg);
            }
        }
        let raw_url = format!("{}{}", spec.base_url.trim_end_matches('/'), path);
        let mut url = Url::parse(&raw_url)
            .map_err(|e| ExecError::Config(format!("cannot build request URL: {e}")))?;

        // Query.
        {
            let mut q = url.query_pairs_mut();
            for (loc, _, wire, v) in &values {
                if *loc == ParamLocation::Query {
                    for item in args::query_values(v) {
                        q.append_pair(wire, &item);
                    }
                }
            }
        }
        if url.query() == Some("") {
            url.set_query(None);
        }

        // Headers.
        let mut headers = HeaderMap::new();
        let mut bad = ValidationErrors::default();
        for (loc, name, wire, v) in &values {
            if *loc != ParamLocation::Header {
                continue;
            }
            match (
                HeaderName::from_bytes(wire.as_bytes()),
                HeaderValue::from_str(&args::joined_value(v)),
            ) {
                (Ok(n), Ok(val)) => {
                    headers.insert(n, val);
                }
                _ => bad.push(*name, "not a valid HTTP header value"),
            }
        }
        if !bad.is_empty() {
            return Err(ExecError::InvalidArgs(bad));
        }

        // Body.
        let body_fields: Map<String, Value> = values
            .iter()
            .filter(|(loc, ..)| *loc == ParamLocation::Body)
            .map(|(_, _, wire, v)| ((*wire).to_owned(), (*v).clone()))
            .collect();
        let body = match whole_body {
            Some(v) => Some(v.clone()),
            None if !body_fields.is_empty() => Some(Value::Object(body_fields)),
            None => None,
        };

        // Auth.
        let mut secrets_used = Vec::new();
        if let Some(cfg) = auth.filter(|c| c.kind.is_oauth()) {
            let token = oauth_token.ok_or_else(|| {
                ExecError::Config(format!(
                    "auth config `{}` needs an OAuth access token",
                    cfg.name
                ))
            })?;
            headers.insert(AUTHORIZATION, sensitive(&format!("Bearer {token}"))?);
            secrets_used.push(token.to_owned());
        } else if let Some(AuthKind::IdentityAssertion { header, .. }) = auth.map(|c| &c.kind) {
            let cfg = auth.expect("matched");
            let jwt = oauth_token.ok_or_else(|| {
                ExecError::Config(format!(
                    "auth config `{}` needs a signed identity assertion",
                    cfg.name
                ))
            })?;
            secrets_used.push(jwt.to_owned());
            if header.eq_ignore_ascii_case("authorization") {
                headers.insert(AUTHORIZATION, sensitive(&format!("Bearer {jwt}"))?);
            } else {
                let n = HeaderName::from_bytes(header.as_bytes()).map_err(|_| {
                    ExecError::Config(format!("auth header name `{header}` is invalid"))
                })?;
                headers.insert(n, sensitive(jwt)?);
                // The tenant's service credential goes along.
                let secret = self.resolve_secret(cfg).await?;
                headers.insert(AUTHORIZATION, sensitive(&format!("Bearer {secret}"))?);
                secrets_used.push(secret);
            }
        } else if let Some(cfg) = auth {
            let secret = self.resolve_secret(cfg).await?;
            match &cfg.kind {
                AuthKind::Bearer => {
                    headers.insert(AUTHORIZATION, sensitive(&format!("Bearer {secret}"))?);
                }
                AuthKind::Basic { username } => {
                    let token = base64_encode(format!("{username}:{secret}").as_bytes());
                    headers.insert(AUTHORIZATION, sensitive(&format!("Basic {token}"))?);
                    secrets_used.push(token);
                }
                AuthKind::OAuth2ClientCredentials { .. }
                | AuthKind::OAuth2AuthorizationCode { .. }
                | AuthKind::OAuth2TokenExchange { .. }
                | AuthKind::IdentityAssertion { .. } => unreachable!("handled above"),
                AuthKind::ApiKey { location, name } => match location {
                    ApiKeyLocation::Header => {
                        let n = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                            ExecError::Config(format!("auth header name `{name}` is invalid"))
                        })?;
                        headers.insert(n, sensitive(&secret)?);
                    }
                    ApiKeyLocation::Query => {
                        url.query_pairs_mut().append_pair(name, &secret);
                    }
                },
            }
            secrets_used.push(secret);
        }
        let redact = |s: &str| redact_all(s, &secrets_used);

        let limits = call_limits();
        let timeout_ms = limits
            .as_ref()
            .map_or(spec.timeout_ms, |l| spec.timeout_ms.min(l.max_timeout_ms));
        let max_bytes = limits.map_or(MAX_RESPONSE_BYTES, |l| {
            l.max_response_bytes.min(MAX_RESPONSE_BYTES)
        });
        let method = to_reqwest_method(spec.method);
        let mut req = self
            .client
            .request(method.clone(), url.clone())
            .headers(headers)
            .timeout(Duration::from_millis(u64::from(timeout_ms)));
        if let Some(b) = &body {
            req = req.json(b);
        }

        egress::check_url(&url, self.egress).map_err(ExecError::Request)?;
        check_allowlist(&url).map_err(ExecError::Request)?;
        tracing::debug!(method = %method, url = %redact(url.as_str()), "upstream request");
        let mut resp = req.send().await.map_err(|e| {
            let msg = if e.is_timeout() {
                format!("timed out after {timeout_ms} ms")
            } else if let Some(m) = egress::blocked_reason(&e) {
                m
            } else if e.is_connect() {
                format!(
                    "could not connect to {}: {}",
                    redact(url.as_str()),
                    e.without_url()
                )
            } else {
                e.without_url().to_string()
            };
            ExecError::Request(redact(&msg))
        })?;

        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut bytes = Vec::new();
        let mut truncated = false;
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    let room = max_bytes - bytes.len();
                    if chunk.len() > room {
                        bytes.extend_from_slice(&chunk[..room]);
                        truncated = true;
                        break;
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(e) => {
                    let msg = if e.is_timeout() {
                        format!("timed out after {timeout_ms} ms while reading the response")
                    } else {
                        format!("error reading response: {}", e.without_url())
                    };
                    return Err(ExecError::Request(redact(&msg)));
                }
            }
        }

        Ok(HttpOutcome {
            method: method.to_string(),
            url: redact(resp.url().as_str()),
            status,
            content_type,
            body: redact(&String::from_utf8_lossy(&bytes)),
            truncated,
        })
    }

    async fn resolve_secret(&self, cfg: &AuthConfig) -> Result<String, ExecError> {
        let name = &cfg.name;
        let ctx = SecretCtx {
            project_id: cfg.project_id,
        };
        let why = match self.secrets.resolve(&ctx, &cfg.secret_ref).await {
            Ok(value) if !value.is_empty() => return Ok(value),
            Ok(_) => format!("auth config `{name}`: secret `{}` is empty", cfg.secret_ref),
            Err(e) => format!("auth config `{name}`: {e}"),
        };
        if self.secrets.hides_details(&ctx, &cfg.secret_ref).await {
            tracing::warn!(project = %cfg.project_id, error = why, "a tool's secret can't be used");
            return Err(ExecError::WaitingOnProvider);
        }
        Err(ExecError::Config(why))
    }
}

fn sensitive(v: &str) -> Result<HeaderValue, ExecError> {
    let mut h = HeaderValue::from_str(v).map_err(|_| {
        ExecError::Config("secret contains characters not allowed in a header".into())
    })?;
    h.set_sensitive(true);
    Ok(h)
}

fn to_reqwest_method(m: HttpMethod) -> reqwest::Method {
    match m {
        HttpMethod::Get => reqwest::Method::GET,
        HttpMethod::Post => reqwest::Method::POST,
        HttpMethod::Put => reqwest::Method::PUT,
        HttpMethod::Patch => reqwest::Method::PATCH,
        HttpMethod::Delete => reqwest::Method::DELETE,
        HttpMethod::Head => reqwest::Method::HEAD,
        HttpMethod::Options => reqwest::Method::OPTIONS,
    }
}

/// Replaces every secret (raw and URL-encoded forms) with a marker.
fn redact_all(s: &str, secrets: &[String]) -> String {
    let mut out = s.to_owned();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        out = out.replace(secret.as_str(), REDACTED);
        let encoded: String = url_encode(secret);
        if encoded != *secret {
            out = out.replace(&encoded, REDACTED);
        }
    }
    out
}

fn url_encode(s: &str) -> String {
    let mut u = Url::parse("http://x/").expect("static URL");
    u.query_pairs_mut().append_pair("k", s);
    u.query().unwrap_or("").trim_start_matches("k=").to_owned()
}

fn base64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
#[path = "../tests/unit/lib.rs"]
mod tests;
