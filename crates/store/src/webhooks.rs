//! Operator webhooks: endpoints and the delivery outbox (hosted mode).

use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use crate::{OperatorStore, StoreError};

/// An endpoint as listed: never its secret.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WebhookEndpoint {
    pub id: String,
    pub url: String,
    pub events: Vec<String>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
}

/// A delivery claimed for sending.
#[derive(Clone)]
pub struct DueDelivery {
    pub id: String,
    pub event: String,
    pub url: String,
    pub secret_wrapped: Vec<u8>,
    pub secret_kek: String,
    pub body: String,
    pub idempotency_key: String,
    /// Attempts made before this one.
    pub attempts: i32,
}

impl std::fmt::Debug for DueDelivery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DueDelivery")
            .field("id", &self.id)
            .field("event", &self.event)
            .field("url", &self.url)
            .field("attempts", &self.attempts)
            .finish_non_exhaustive()
    }
}

fn endpoint(r: &sqlx::postgres::PgRow) -> Result<WebhookEndpoint, StoreError> {
    Ok(WebhookEndpoint {
        id: r.try_get("id")?,
        url: r.try_get("url")?,
        events: r.try_get("events")?,
        enabled: r.try_get("enabled")?,
        created_at: r.try_get("created_at")?,
    })
}

impl OperatorStore {
    pub async fn create_webhook(
        &self,
        url: &str,
        events: &[String],
        secret_wrapped: &[u8],
        secret_kek: &str,
    ) -> Result<WebhookEndpoint, StoreError> {
        let r = sqlx::query(
            "INSERT INTO webhook_endpoints (id, url, secret_wrapped, secret_kek, events) \
             VALUES ($1, $2, $3, $4, $5) RETURNING id, url, events, enabled, created_at",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(url)
        .bind(secret_wrapped)
        .bind(secret_kek)
        .bind(events)
        .fetch_one(self.pool())
        .await?;
        endpoint(&r)
    }

    pub async fn list_webhooks(&self) -> Result<Vec<WebhookEndpoint>, StoreError> {
        sqlx::query(
            "SELECT id, url, events, enabled, created_at FROM webhook_endpoints ORDER BY created_at",
        )
        .fetch_all(self.pool())
        .await?
        .iter()
        .map(endpoint)
        .collect()
    }

    /// Every endpoint's wrapped signing secret: (id, wrapped, KEK id).
    pub async fn webhook_secrets(&self) -> Result<Vec<(String, Vec<u8>, String)>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT id, secret_wrapped, secret_kek FROM webhook_endpoints ORDER BY created_at",
        )
        .fetch_all(self.pool())
        .await?)
    }

    /// Replaces an endpoint's wrapped secret if it is still `was`; false
    /// when it changed meanwhile.
    pub async fn set_webhook_secret(
        &self,
        id: &str,
        was: &[u8],
        wrapped: &[u8],
        kek: &str,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query(
            "UPDATE webhook_endpoints SET secret_wrapped = $3, secret_kek = $4              WHERE id = $1 AND secret_wrapped = $2",
        )
        .bind(id)
        .bind(was)
        .bind(wrapped)
        .bind(kek)
        .execute(self.pool())
        .await?
        .rows_affected()
            == 1)
    }

    pub async fn delete_webhook(&self, id: &str) -> Result<(), StoreError> {
        let n = sqlx::query("DELETE FROM webhook_endpoints WHERE id = $1")
            .bind(id)
            .execute(self.pool())
            .await?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound("webhook"));
        }
        Ok(())
    }

    /// Queues `event` for every enabled endpoint subscribed to it (or to
    /// `*`), once per endpoint and `key`; the number queued.
    pub async fn enqueue_event(
        &self,
        event: &str,
        data: &serde_json::Value,
        key: &str,
        now: DateTime<Utc>,
    ) -> Result<u64, StoreError> {
        let eps: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM webhook_endpoints WHERE enabled AND ($1 = ANY(events) OR '*' = ANY(events))",
        )
        .bind(event)
        .fetch_all(self.pool())
        .await?;
        let mut n = 0;
        for ep in eps {
            let id = Uuid::new_v4().to_string();
            let body = serde_json::json!({
                "id": id,
                "type": event,
                "created_at": now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                "data": data,
            })
            .to_string();
            n += sqlx::query(
                "INSERT INTO webhook_outbox (id, endpoint_id, event, body, idempotency_key, next_at) \
                 VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (endpoint_id, idempotency_key) DO NOTHING",
            )
            .bind(&id)
            .bind(&ep)
            .bind(event)
            .bind(&body)
            .bind(key)
            .bind(now)
            .execute(self.pool())
            .await?
            .rows_affected();
        }
        Ok(n)
    }

    /// Claims up to `n` deliveries due at `now`; a claim lasts until
    /// `lease_until`, after which an unfinished delivery is due again.
    pub async fn claim_deliveries(
        &self,
        now: DateTime<Utc>,
        lease_until: DateTime<Utc>,
        n: i64,
    ) -> Result<Vec<DueDelivery>, StoreError> {
        let rows = sqlx::query(
            "WITH c AS ( \
               UPDATE webhook_outbox SET next_at = $2 WHERE id IN ( \
                 SELECT o.id FROM webhook_outbox o \
                 JOIN webhook_endpoints e ON e.id = o.endpoint_id AND e.enabled \
                 WHERE o.delivered_at IS NULL AND o.failed_at IS NULL AND o.next_at <= $1 \
                 ORDER BY o.next_at LIMIT $3 FOR UPDATE OF o SKIP LOCKED) \
               RETURNING id, endpoint_id, event, body, idempotency_key, attempts) \
             SELECT c.*, e.url, e.secret_wrapped, e.secret_kek FROM c \
             JOIN webhook_endpoints e ON e.id = c.endpoint_id",
        )
        .bind(now)
        .bind(lease_until)
        .bind(n)
        .fetch_all(self.pool())
        .await?;
        rows.iter()
            .map(|r| {
                Ok(DueDelivery {
                    id: r.try_get("id")?,
                    event: r.try_get("event")?,
                    url: r.try_get("url")?,
                    secret_wrapped: r.try_get("secret_wrapped")?,
                    secret_kek: r.try_get("secret_kek")?,
                    body: r.try_get("body")?,
                    idempotency_key: r.try_get("idempotency_key")?,
                    attempts: r.try_get("attempts")?,
                })
            })
            .collect()
    }

    pub async fn mark_delivered(&self, id: &str, now: DateTime<Utc>) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE webhook_outbox SET delivered_at = $2, attempts = attempts + 1, last_error = NULL \
             WHERE id = $1",
        )
        .bind(id)
        .bind(now)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Records a failed attempt: due again at `next_at`, or given up for
    /// good when `None`.
    pub async fn mark_failed(
        &self,
        id: &str,
        now: DateTime<Utc>,
        next_at: Option<DateTime<Utc>>,
        error: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE webhook_outbox SET attempts = attempts + 1, last_error = $3, \
             next_at = coalesce($4, next_at), failed_at = CASE WHEN $4 IS NULL THEN $2 END \
             WHERE id = $1",
        )
        .bind(id)
        .bind(now)
        .bind(error.chars().take(500).collect::<String>())
        .bind(next_at)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Deletes deliveries that were delivered or given up before `before`
    /// (pending ones stay). Their idempotency keys go with them, so keep
    /// them longer than any job looks back.
    pub async fn prune_webhook_outbox(&self, before: DateTime<Utc>) -> Result<u64, StoreError> {
        Ok(
            sqlx::query("DELETE FROM webhook_outbox WHERE delivered_at < $1 OR failed_at < $1")
                .bind(before)
                .execute(self.pool())
                .await?
                .rows_affected(),
        )
    }
}
