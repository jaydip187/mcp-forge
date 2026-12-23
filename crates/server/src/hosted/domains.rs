//! Custom domains (Phase 6b): a tenant adds a host name, publishes
//! `_mcp-forge.{domain} TXT "mcp-forge-verify={token}"`, and once that is
//! seen (through DNS-over-HTTPS) the tenant is served on it exactly as on
//! its path address. `GET /internal/domains/allowed?domain=` tells an
//! on-demand-TLS ingress which names it may get certificates for.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use forge_core::{normalize_custom_domain, ValidationErrors, MAX_TENANT_DOMAINS};
use forge_store::{StoreError, TenantDomain, TenantStore};
use serde::Deserialize;
use serde_json::{json, Value};

use super::operator_api::{tenant, OpError, OpResult, Operator};
use super::portal_api::{Portal, PortalResult};
use super::resolve::{resolve_tenant, Resolved};
use super::HostedState;

/// How long a node trusts what it looked up about a host name.
const CACHE_TTL: Duration = Duration::from_secs(60);
/// Unverified claims are checked again, and dropped after this long.
pub const CLAIM_DAYS: i64 = 7;
pub const DEFAULT_DOH_URL: &str = "https://cloudflare-dns.com/dns-query";

/// Which tenant (slug) serves each custom host name, per node.
pub struct Domains {
    cache: Mutex<HashMap<String, (Option<String>, Instant)>>,
    http: reqwest::Client,
}

impl Default for Domains {
    fn default() -> Self {
        Self {
            cache: Mutex::default(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("http client"),
        }
    }
}

impl Domains {
    /// The slug of the active tenant `domain` (normalized) is verified for.
    pub async fn owner(&self, s: &HostedState, domain: &str) -> Option<String> {
        if let Some((slug, at)) = self.cache.lock().expect("domain cache").get(domain) {
            if at.elapsed() < CACHE_TTL {
                return slug.clone();
            }
        }
        let slug = match s.store.operator().verified_domain_tenant(domain).await {
            Ok(v) => v,
            Err(e) => {
                tracing::error!(error = %e, "looking up a custom domain");
                return None;
            }
        };
        let mut cache = self.cache.lock().expect("domain cache");
        if cache.len() > 10_000 {
            cache.clear();
        }
        cache.insert(domain.to_owned(), (slug.clone(), Instant::now()));
        slug
    }

    pub fn forget(&self, domain: &str) {
        self.cache.lock().expect("domain cache").remove(domain);
    }

    /// Looks the TXT record up; `Err` says why the domain isn't verified.
    async fn check(&self, doh_url: &str, d: &TenantDomain) -> Result<(), String> {
        let (name, want) = record(d);
        let mut url =
            url::Url::parse(doh_url).map_err(|_| "the DNS-over-HTTPS URL is invalid".to_owned())?;
        url.query_pairs_mut()
            .append_pair("name", &name)
            .append_pair("type", "TXT");
        let r = self
            .http
            .get(url)
            .header("accept", "application/dns-json")
            .send()
            .await
            .map_err(|e| format!("couldn't look up the TXT record: {}", e.without_url()))?;
        if !r.status().is_success() {
            return Err(format!(
                "couldn't look up the TXT record: the resolver answered {}",
                r.status().as_u16()
            ));
        }
        let body: Value = r
            .json()
            .await
            .map_err(|_| "couldn't look up the TXT record: unreadable answer".to_owned())?;
        let found = body["Answer"].as_array().is_some_and(|a| {
            a.iter()
                .filter(|x| x["type"] == 16)
                .filter_map(|x| x["data"].as_str())
                .any(|data| txt_value(data) == want)
        });
        if found {
            Ok(())
        } else {
            Err(format!("no TXT record {name} with the value {want} yet"))
        }
    }
}

/// A TXT record's text: its quoted strings joined (`"a" "b"` → `ab`).
fn txt_value(data: &str) -> String {
    let d = data.trim();
    if !d.starts_with('"') {
        return d.to_owned();
    }
    d.split('"')
        .enumerate()
        .filter(|(i, _)| i % 2 == 1)
        .map(|(_, s)| s)
        .collect()
}

/// The TXT record that proves `d` is the tenant's: name and value.
fn record(d: &TenantDomain) -> (String, String) {
    if d.neutral_record {
        (
            format!("_domain-verify.{}", d.domain),
            format!("domain-verify={}", d.verify_token),
        )
    } else {
        (
            format!("_mcp-forge.{}", d.domain),
            format!("mcp-forge-verify={}", d.verify_token),
        )
    }
}

fn describe(s: &HostedState, d: &TenantDomain) -> Value {
    let (txt_name, txt_value) = record(d);
    json!({
        "domain": d.domain,
        "verified": d.verified_at.is_some(),
        "verified_at": d.verified_at,
        "created_at": d.created_at,
        "checked_at": d.checked_at,
        "last_error": d.last_error,
        "verify_token": d.verify_token,
        "txt_name": txt_name,
        "txt_value": txt_value,
        "cname_target": s.cfg.base_domain,
    })
}

#[derive(Deserialize)]
pub(crate) struct AddDomain {
    domain: String,
}

fn normalize(s: &HostedState, raw: &str) -> Result<String, OpError> {
    normalize_custom_domain(raw, &s.cfg.base_domain).map_err(OpError::from)
}

async fn add_core(s: &HostedState, ts: &TenantStore, raw: &str) -> OpResult<Value> {
    let d = normalize(s, raw)?;
    if s.store
        .operator()
        .verified_domain_tenant(&d)
        .await?
        .is_some()
    {
        return Err(StoreError::Conflict(format!("{d} is already in use")).into());
    }
    let added = ts.add_domain(&d, MAX_TENANT_DOMAINS).await?;
    Ok(describe(s, &added))
}

/// Checks a claim now and records the outcome.
pub(crate) async fn verify_core(
    s: &HostedState,
    ts: &TenantStore,
    slug: &str,
    raw: &str,
) -> OpResult<Value> {
    let d = ts.get_domain(&normalize(s, raw)?).await?;
    let outcome = s.domains.check(&s.cfg.doh_url, &d).await;
    let recorded = match &outcome {
        Ok(()) => ts.record_domain_check(&d.domain, true, None).await,
        Err(why) => ts.record_domain_check(&d.domain, false, Some(why)).await,
    };
    let recorded = match recorded {
        Ok(r) => r,
        // Someone else holds it verified.
        Err(StoreError::Conflict(m)) => ts.record_domain_check(&d.domain, false, Some(&m)).await?,
        Err(e) => return Err(e.into()),
    };
    s.domains.forget(&d.domain);
    if recorded.verified_at.is_some() && d.verified_at.is_none() {
        tracing::info!(domain = %d.domain, tenant = slug, "custom domain verified");
    }
    Ok(describe(s, &recorded))
}

async fn delete_core(s: &HostedState, ts: &TenantStore, raw: &str) -> OpResult<()> {
    let d = normalize(s, raw)?;
    ts.delete_domain(&d).await?;
    s.domains.forget(&d);
    Ok(())
}

async fn list_core(s: &HostedState, ts: &TenantStore) -> OpResult<Value> {
    Ok(json!(ts
        .list_domains()
        .await?
        .iter()
        .map(|d| describe(s, d))
        .collect::<Vec<_>>()))
}

// ---- operator API ----------------------------------------------------------

pub fn operator_router() -> Router<HostedState> {
    Router::new()
        .route("/tenants/{tenant}/domains", get(op_list).post(op_add))
        .route(
            "/tenants/{tenant}/domains/{domain}",
            axum::routing::delete(op_delete),
        )
        .route("/tenants/{tenant}/domains/{domain}/verify", post(op_verify))
}

async fn op_list(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let t = tenant(&s, &t).await?;
    Ok(Json(list_core(&s, &s.store.tenant(t.id)).await?))
}

async fn op_add(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
    Json(b): Json<AddDomain>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("tenants:write")?;
    let t = tenant(&s, &t).await?;
    let v = add_core(&s, &s.store.tenant(t.id), &b.domain).await?;
    Ok((StatusCode::CREATED, Json(v)))
}

async fn op_verify(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, d)): Path<(String, String)>,
) -> OpResult<Json<Value>> {
    op.need("tenants:write")?;
    let t = tenant(&s, &t).await?;
    Ok(Json(
        verify_core(&s, &s.store.tenant(t.id), &t.slug, &d).await?,
    ))
}

async fn op_delete(
    op: Operator,
    State(s): State<HostedState>,
    Path((t, d)): Path<(String, String)>,
) -> OpResult<StatusCode> {
    op.need("tenants:write")?;
    let t = tenant(&s, &t).await?;
    delete_core(&s, &s.store.tenant(t.id), &d).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- portal (admins) -------------------------------------------------------

pub fn portal_router() -> Router<HostedState> {
    let mut r = Router::new();
    for prefix in ["", "/t/{tenant}"] {
        let p = format!("{prefix}/portal/api");
        r = r
            .route(&format!("{p}/domains"), get(p_list).post(p_add))
            .route(
                &format!("{p}/domains/{{domain}}"),
                axum::routing::delete(p_delete),
            )
            .route(&format!("{p}/domains/{{domain}}/verify"), post(p_verify));
    }
    r
}

fn domain_param(params: &axum::extract::RawPathParams) -> String {
    params
        .iter()
        .find(|(k, _)| *k == "domain")
        .map(|(_, v)| v.to_owned())
        .unwrap_or_default()
}

async fn p_list(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    p.admin()?;
    Ok(Json(list_core(&s, &p.store(&s)).await?))
}

async fn p_add(
    State(s): State<HostedState>,
    p: Portal,
    Json(b): Json<AddDomain>,
) -> PortalResult<(StatusCode, Json<Value>)> {
    p.admin()?;
    p.write()?;
    let v = add_core(&s, &p.store(&s), &b.domain).await?;
    Ok((StatusCode::CREATED, Json(v)))
}

async fn p_verify(
    State(s): State<HostedState>,
    p: Portal,
    params: axum::extract::RawPathParams,
) -> PortalResult<Json<Value>> {
    p.admin()?;
    p.write()?;
    let d = domain_param(&params);
    Ok(Json(
        verify_core(&s, &p.store(&s), &p.site.tenant.slug, &d).await?,
    ))
}

async fn p_delete(
    State(s): State<HostedState>,
    p: Portal,
    params: axum::extract::RawPathParams,
) -> PortalResult<StatusCode> {
    p.admin()?;
    p.write()?;
    delete_core(&s, &p.store(&s), &domain_param(&params)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- ask endpoint ------------------------------------------------------------

pub fn internal_router() -> Router<HostedState> {
    Router::new().route("/internal/domains/allowed", get(allowed))
}

#[derive(Deserialize)]
struct AskQuery {
    domain: Option<String>,
}

/// 200 when a certificate may be issued for `domain`: a verified custom
/// domain or the base domain; 404 otherwise.
async fn allowed(State(s): State<HostedState>, Query(q): Query<AskQuery>) -> Response {
    let Some(raw) = q.domain.filter(|d| !d.trim().is_empty()) else {
        return super::error(StatusCode::BAD_REQUEST, "bad_request", "pass ?domain=");
    };
    let host = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    let yes = match resolve_tenant(&host, "/", &s.cfg.base_domain) {
        Resolved::Base => true,
        _ => match normalize_custom_domain(&host, &s.cfg.base_domain) {
            Ok(d) => s.domains.owner(&s, &d).await.is_some(),
            Err(ValidationErrors { .. }) => false,
        },
    };
    if yes {
        StatusCode::OK.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

/// The hourly pass: checks recent unverified claims again and drops the
/// ones never verified within [`CLAIM_DAYS`].
pub async fn recheck(s: &HostedState) -> Result<(), StoreError> {
    let op = s.store.operator();
    let since = chrono::Utc::now() - chrono::Duration::days(CLAIM_DAYS);
    let pruned = op.prune_unverified_domains(since).await?;
    if pruned > 0 {
        tracing::info!(pruned, "dropped custom domains never verified");
    }
    for (tid, domain) in op.domains_to_check(since).await? {
        let Ok(t) = op.get_tenant(tid).await else {
            continue;
        };
        if let Err(e) = verify_core(s, &s.store.tenant(tid), &t.slug, &domain).await {
            tracing::warn!(domain, error = ?e.describe(), "checking a custom domain");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn txt_values_join_their_strings() {
        assert_eq!(super::txt_value("\"a=b\""), "a=b");
        assert_eq!(
            super::txt_value("\"mcp-forge-\" \"verify=x\""),
            "mcp-forge-verify=x"
        );
        assert_eq!(super::txt_value("plain"), "plain");
    }
}
