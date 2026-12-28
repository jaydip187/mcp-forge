//! Client ID Metadata Documents: an app's `client_id` is the https address
//! of a document that names it and its return addresses. This fetches and
//! checks that document; `oauth_core` decides when and keeps the copy.

use chrono::Duration;
use forge_exec_http::egress::{self, EgressPolicy};
use reqwest::header::{ACCEPT, CACHE_CONTROL};
use reqwest::{StatusCode, Url};
use serde::de::IgnoredAny;
use serde::Deserialize;

use crate::oauth_core::{redirect_uri_ok, MAX_REDIRECT_URIS};

const MAX_ADDRESS: usize = 2000;
const MAX_BYTES: usize = 5 * 1024;
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const MIN_KEEP: i64 = 5 * 60;
const DEFAULT_KEEP: i64 = 60 * 60;
const MAX_KEEP: i64 = 24 * 60 * 60;

/// Why a document can't be used. The text is for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocError {
    /// The app's site may answer later; a stored copy still counts.
    Temporary(String),
    /// The document is gone or breaks the rules; a stored copy is withdrawn.
    Invalid(String),
}

impl std::fmt::Display for DocError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (DocError::Temporary(why) | DocError::Invalid(why)) = self;
        f.write_str(why)
    }
}

fn invalid(why: impl Into<String>) -> DocError {
    DocError::Invalid(why.into())
}

/// Why a request failed, with every cause and without the address: its
/// query may say something about a person. A name that leads to a private
/// address is temporary too, so nobody learns from the page shown which
/// internal names exist.
fn failed(e: reqwest::Error) -> DocError {
    let connecting = e.is_connect();
    let blocked = egress::blocked_reason(&e);
    let e = e.without_url();
    let mut why = blocked.unwrap_or_else(|| {
        let mut why = e.to_string();
        let mut cause = std::error::Error::source(&e);
        while let Some(c) = cause {
            why = format!("{why}: {c}");
            cause = c.source();
        }
        why
    });
    if connecting {
        why.push_str(
            " (if this server can't reach the internet, start it with --client-id-documents off)",
        );
    }
    DocError::Temporary(why)
}

/// What a document says about an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub name: String,
    pub redirect_uris: Vec<String>,
}

/// Checks a document's address before anything is fetched. Checked as
/// written: a client ID is never normalized.
fn check_address(client_id: &str, issuer: &str, allow_http: bool) -> Result<Url, DocError> {
    let rest = client_id
        .strip_prefix("https://")
        .or_else(|| client_id.strip_prefix("http://").filter(|_| allow_http))
        .ok_or_else(|| invalid("the address isn't https"))?;
    // The URL parser would quietly drop or change these.
    if client_id.len() > MAX_ADDRESS
        || !client_id.bytes().all(|b| b.is_ascii_graphic())
        || client_id.contains(['\\', '#'])
    {
        return Err(invalid(
            "the address is too long or has a refused character",
        ));
    }
    let rest = rest.split('?').next().unwrap_or_default();
    let (site, path) = rest.split_once('/').unwrap_or((rest, ""));
    if site.is_empty() || site.contains('@') {
        return Err(invalid("the address names no site, or a user"));
    }
    if path.is_empty() {
        return Err(invalid("the address has no path"));
    }
    if path.split('/').any(|part| {
        matches!(
            part.to_ascii_lowercase().replace("%2e", ".").as_str(),
            "." | ".."
        )
    }) {
        return Err(invalid("the address has a . or .. part"));
    }
    let url = Url::parse(client_id).map_err(|e| invalid(format!("not an address: {e}")))?;
    if Url::parse(issuer).is_ok_and(|i| i.origin() == url.origin()) {
        return Err(invalid("the address is on this server"));
    }
    Ok(url)
}

/// The parts of a document that matter here (names from RFC 7591).
#[derive(Deserialize)]
struct Raw {
    client_id: String,
    client_name: Option<String>,
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
    client_secret: Option<IgnoredAny>,
    client_secret_expires_at: Option<IgnoredAny>,
}

/// Checks a fetched document against the rules for public clients.
fn parse_document(client_id: &str, body: &[u8]) -> Result<Document, DocError> {
    let raw: Raw = serde_json::from_slice(body)
        .map_err(|e| invalid(format!("not a client ID document: {e}")))?;
    if raw.client_id != client_id {
        return Err(invalid("the document names another client_id"));
    }
    if raw.client_secret.is_some() || raw.client_secret_expires_at.is_some() {
        return Err(invalid("the document has a client secret"));
    }
    // The list decides; the single field is the older form.
    let methods = raw
        .token_endpoint_auth_methods_supported
        .or_else(|| raw.token_endpoint_auth_method.map(|m| vec![m]))
        .unwrap_or_else(|| vec!["none".into()]);
    if methods.iter().any(|m| m.starts_with("client_secret_")) {
        return Err(invalid("the document asks for a shared secret"));
    }
    if !methods.iter().any(|m| m == "none") {
        return Err(invalid("the app can't connect as a public client"));
    }
    let lacks = |list: &Option<Vec<String>>, want: &str| {
        list.as_ref().is_some_and(|l| !l.iter().any(|x| x == want))
    };
    if lacks(&raw.grant_types, "authorization_code") || lacks(&raw.response_types, "code") {
        return Err(invalid("the app doesn't use authorization codes"));
    }
    let uris = raw.redirect_uris;
    if uris.is_empty() || uris.len() > MAX_REDIRECT_URIS {
        return Err(invalid("the document needs 1 to 10 redirect_uris"));
    }
    if uris
        .iter()
        .any(|u| u.len() > MAX_ADDRESS || !redirect_uri_ok(u))
    {
        return Err(invalid(
            "the document has a redirect URI that isn't allowed",
        ));
    }
    let name = raw.client_name.as_deref().map(str::trim).unwrap_or("");
    let name = if name.is_empty() {
        site(client_id)
    } else {
        name.chars().take(100).collect()
    };
    Ok(Document {
        name,
        redirect_uris: uris,
    })
}

/// The site a document's address is on.
pub fn site(client_id: &str) -> String {
    Url::parse(client_id)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default()
}

/// How long a copy counts as fresh, from the answer's `Cache-Control`.
fn keep_for(cache_control: Option<&str>) -> Duration {
    let mut keep = DEFAULT_KEEP;
    for part in cache_control.unwrap_or_default().split(',') {
        let part = part.trim().to_ascii_lowercase();
        if part == "no-store" || part == "no-cache" {
            return Duration::seconds(MIN_KEEP);
        }
        if let Some(n) = part
            .strip_prefix("max-age=")
            .and_then(|n| n.trim_matches('"').parse::<u64>().ok())
        {
            keep = i64::try_from(n).unwrap_or(MAX_KEEP);
        }
    }
    Duration::seconds(keep.clamp(MIN_KEEP, MAX_KEEP))
}

/// Fetches client ID documents.
pub struct ClientDocs {
    client: reqwest::Client,
    policy: EgressPolicy,
    allow_http: bool,
}

impl ClientDocs {
    /// https and public addresses only, whatever tool calls may reach.
    pub fn guarded() -> Self {
        Self::new(true, false)
    }

    /// Also reads documents from a mock server on this machine.
    #[doc(hidden)]
    pub fn for_tests() -> Self {
        Self::new(false, true)
    }

    fn new(block_private: bool, allow_http: bool) -> Self {
        let policy = EgressPolicy { block_private };
        let client = egress::client_builder(policy)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .expect("client document HTTP client");
        Self {
            client,
            policy,
            allow_http,
        }
    }

    /// Whether a `client_id` is meant as a document's address. The IDs this
    /// server hands out never are.
    pub fn is_document(&self, client_id: &str) -> bool {
        client_id.starts_with("https://") || (self.allow_http && client_id.starts_with("http://"))
    }

    /// Checks a document's address, without fetching anything.
    pub fn check(&self, client_id: &str, issuer: &str) -> Result<Url, DocError> {
        let url = check_address(client_id, issuer, self.allow_http)?;
        egress::check_url(&url, self.policy).map_err(DocError::Invalid)?;
        Ok(url)
    }

    /// The app's document, checked, and how long to keep it. `issuer` is
    /// this authorization server.
    pub async fn fetch(
        &self,
        client_id: &str,
        issuer: &str,
    ) -> Result<(Document, Duration), DocError> {
        let url = self.check(client_id, issuer)?;
        let mut resp = self
            .client
            .get(url)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(failed)?;
        let status = resp.status();
        if status != StatusCode::OK {
            let why = format!("the site answered {status}");
            // Other errors can pass: a site's bot protection answers 403.
            let failing = status.is_client_error() || status.is_server_error();
            let gone = matches!(status, StatusCode::NOT_FOUND | StatusCode::GONE);
            return Err(if failing && !gone {
                DocError::Temporary(why)
            } else {
                DocError::Invalid(why)
            });
        }
        let keep = keep_for(
            resp.headers()
                .get(CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
        );
        let mut body = Vec::new();
        while let Some(part) = resp.chunk().await.map_err(failed)? {
            if body.len() + part.len() > MAX_BYTES {
                return Err(invalid("the document is over 5 KB"));
            }
            body.extend_from_slice(&part);
        }
        Ok((parse_document(client_id, &body)?, keep))
    }
}

#[cfg(test)]
#[path = "../tests/unit/client_docs.rs"]
mod tests;
