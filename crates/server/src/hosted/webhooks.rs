//! Operator webhooks: the `/operator/v1/webhooks` routes, queueing events
//! and the delivery worker. Deliveries go through the egress guard, never
//! follow redirects, and carry an HMAC signature over the exact body.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{delete, get};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use forge_core::ValidationErrors;
use forge_exec_http::egress::{self, EgressPolicy};
use forge_store::{DueDelivery, StoreError};
use serde::Deserialize;
use serde_json::{json, Value};

use super::operator_api::{OpError, OpResult, Operator};
use super::HostedState;

/// Deliveries one worker pass sends at most.
const BATCH: i64 = 50;
/// How long a claimed delivery stays claimed.
const LEASE: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(10);
/// Attempts before a delivery is given up.
pub const MAX_ATTEMPTS: i32 = 20;
const MAX_EVENTS: usize = 20;
pub(super) const MAX_URL: usize = 2048;

/// Sends webhook requests under an egress policy.
pub struct WebhookSender {
    pub(super) client: reqwest::Client,
    pub(super) policy: EgressPolicy,
}

impl WebhookSender {
    pub fn new(policy: EgressPolicy) -> Self {
        let client = egress::client_builder(policy)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .expect("webhook HTTP client");
        Self { client, policy }
    }

    /// Hosted default: private addresses refused.
    pub fn guarded() -> Self {
        Self::new(EgressPolicy {
            block_private: true,
        })
    }

    pub(super) fn check(&self, url: &str) -> Result<reqwest::Url, String> {
        let u = reqwest::Url::parse(url).map_err(|e| format!("not a URL: {e}"))?;
        if !matches!(u.scheme(), "http" | "https") {
            return Err("must be an http or https URL".into());
        }
        if u.host_str().is_none() {
            return Err("must name a host".into());
        }
        if !u.username().is_empty() || u.password().is_some() {
            return Err("must not carry credentials".into());
        }
        egress::check_url(&u, self.policy)?;
        Ok(u)
    }
}

/// Backoff after `attempts` failed attempts: 30 s × 2^(attempts − 1),
/// at most 6 h.
pub fn backoff(attempts: i32) -> chrono::Duration {
    let exp = attempts.clamp(1, 20) - 1;
    let secs = 30i64.saturating_mul(1i64 << exp).min(6 * 3600);
    chrono::Duration::seconds(secs)
}

pub fn router() -> Router<HostedState> {
    Router::new()
        .route("/webhooks", get(list).post(create))
        .route("/webhooks/{id}", delete(remove))
}

#[derive(Deserialize)]
struct CreateBody {
    url: String,
    events: Vec<String>,
}

fn valid_event(e: &str) -> bool {
    e == "*"
        || (!e.is_empty()
            && e.len() <= 64
            && e.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_'))
}

pub(super) fn new_secret() -> String {
    format!("whsec_{}", hex::encode(&forge_hosted::random_key()[..]))
}

async fn create(
    op: Operator,
    State(s): State<HostedState>,
    Json(b): Json<CreateBody>,
) -> OpResult<impl IntoResponse> {
    op.need("webhooks:write")?;
    let mut errs = ValidationErrors::default();
    if b.url.len() > MAX_URL {
        errs.push("url", "is too long");
    } else if let Err(e) = s.webhooks.check(&b.url) {
        errs.push("url", e);
    }
    if b.events.is_empty() || b.events.len() > MAX_EVENTS {
        errs.push("events", format!("list 1 to {MAX_EVENTS} event types"));
    } else if let Some(e) = b.events.iter().find(|e| !valid_event(e)) {
        errs.push("events", format!("{e:?} is not an event type"));
    }
    if !errs.errors.is_empty() {
        return Err(OpError::Store(StoreError::Validation(errs)));
    }
    let secret = new_secret();
    let (wrapped, kek) = s
        .deks
        .provider()
        .wrap(secret.as_bytes())
        .await
        .map_err(|e| OpError::Internal(format!("could not wrap the webhook secret: {e}")))?;
    let ep = s
        .store
        .operator()
        .create_webhook(&b.url, &b.events, &wrapped, &kek)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": ep.id, "url": ep.url, "events": ep.events, "enabled": ep.enabled,
            "created_at": ep.created_at,
            // Shown once.
            "secret": secret,
        })),
    ))
}

async fn list(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    op.need("webhooks:write")?;
    Ok(Json(json!(s.store.operator().list_webhooks().await?)))
}

async fn remove(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<String>,
) -> OpResult<StatusCode> {
    op.need("webhooks:write")?;
    s.store.operator().delete_webhook(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Queues `event` with `data` for every subscribed endpoint, once per
/// endpoint and `key`.
pub async fn enqueue(
    state: &HostedState,
    event: &str,
    data: Value,
    key: &str,
) -> Result<u64, StoreError> {
    state
        .store
        .operator()
        .enqueue_event(event, &data, key, Utc::now())
        .await
}

async fn send(state: &HostedState, d: &DueDelivery) -> Result<u16, String> {
    let url = state.webhooks.check(&d.url)?;
    let secret = state
        .deks
        .provider()
        .unwrap(&d.secret_wrapped, &d.secret_kek)
        .await
        .map_err(|_| "could not unwrap the webhook secret".to_owned())?;
    let sig = forge_hosted::webhooks::sign(&secret, Utc::now().timestamp(), &d.body);
    // The install's own User-Agent, when it set one.
    let user_agent = match state.cfg.user_agent.as_str() {
        forge_exec_http::DEFAULT_USER_AGENT => "mcp-forge-webhooks",
        own => own,
    };
    let r = state
        .webhooks
        .client
        .post(url)
        .header("content-type", "application/json")
        .header("user-agent", user_agent)
        .header("x-forge-signature", sig)
        .header("x-forge-event", &d.event)
        .header("idempotency-key", &d.idempotency_key)
        .body(d.body.clone())
        .send()
        .await
        .map_err(|e| {
            egress::blocked_reason(&e).unwrap_or_else(|| {
                if e.is_timeout() {
                    "timed out".into()
                } else if e.is_connect() {
                    "could not connect".into()
                } else {
                    "request failed".into()
                }
            })
        })?;
    let status = r.status().as_u16();
    if r.status().is_success() {
        Ok(status)
    } else {
        Err(format!("receiver answered {status}"))
    }
}

/// Sends the deliveries due at `now`: each one's event and outcome.
pub async fn deliver_due(
    state: &HostedState,
    now: DateTime<Utc>,
) -> Vec<(String, Result<u16, String>)> {
    let op = state.store.operator();
    let lease = now + chrono::Duration::from_std(LEASE).unwrap_or_default();
    let due = match op.claim_deliveries(now, lease, BATCH).await {
        Ok(d) => d,
        Err(e) => {
            tracing::error!(error = %e, "could not claim webhook deliveries");
            return vec![];
        }
    };
    let mut out = Vec::with_capacity(due.len());
    let mut sends = tokio::task::JoinSet::new();
    for d in due {
        let s = state.clone();
        sends.spawn(async move {
            let r = send(&s, &d).await;
            (d, r)
        });
    }
    while let Some(done) = sends.join_next().await {
        let Ok((d, r)) = done else { continue };
        let attempts = d.attempts + 1;
        let saved = match &r {
            Ok(_) => {
                forge_core::metrics::WEBHOOK_DELIVERIES.inc(&["ok"]);
                op.mark_delivered(&d.id, now).await
            }
            Err(e) => {
                let next = (attempts < MAX_ATTEMPTS).then(|| now + backoff(attempts));
                forge_core::metrics::WEBHOOK_DELIVERIES.inc(&[if next.is_some() {
                    "retry"
                } else {
                    "gave_up"
                }]);
                tracing::warn!(event = %d.event, attempts, error = %e, "webhook delivery failed");
                op.mark_failed(&d.id, now, next, e).await
            }
        };
        if let Err(e) = saved {
            tracing::error!(error = %e, "could not record a webhook delivery");
        }
        out.push((d.event, r));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps() {
        assert_eq!(backoff(1).num_seconds(), 30);
        assert_eq!(backoff(2).num_seconds(), 60);
        assert_eq!(backoff(5).num_seconds(), 480);
        assert_eq!(backoff(19).num_seconds(), 6 * 3600);
    }

    #[test]
    fn events_are_checked() {
        assert!(valid_event("usage.hourly"));
        assert!(valid_event("*"));
        assert!(!valid_event("Usage"));
        assert!(!valid_event(""));
        assert!(!valid_event("a b"));
    }
}
