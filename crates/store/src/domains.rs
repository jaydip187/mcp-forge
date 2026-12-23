//! Custom domains (hosted): claimed per tenant, served once verified.

use chrono::{DateTime, Utc};
use forge_core::TenantId;
use serde::Serialize;

use crate::api_keys::random_secret;
use crate::operator::OperatorStore;
use crate::{now, on_unique, StoreError, TenantStore};

/// A tenant's claim on a host name. `verify_token` is published in DNS, not
/// a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TenantDomain {
    pub domain: String,
    pub verify_token: String,
    pub created_at: DateTime<Utc>,
    pub verified_at: Option<DateTime<Utc>>,
    pub checked_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    /// Checked by the record without the software's name. False for domains
    /// added before it existed: their owners were told the older one.
    pub neutral_record: bool,
}

type Row = (
    String,
    String,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<String>,
    bool,
);

const COLUMNS: &str =
    "domain, verify_token, created_at, verified_at, checked_at, last_error, neutral_record";

fn from_row(r: Row) -> TenantDomain {
    TenantDomain {
        domain: r.0,
        verify_token: r.1,
        created_at: r.2,
        verified_at: r.3,
        checked_at: r.4,
        last_error: r.5,
        neutral_record: r.6,
    }
}

impl TenantStore {
    /// Claims `domain` (already normalized) unless the tenant has `max`.
    pub async fn add_domain(&self, domain: &str, max: usize) -> Result<TenantDomain, StoreError> {
        let mut tx = self.pg_tx().await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM tenant_domains")
            .fetch_one(&mut *tx)
            .await?;
        if count >= max as i64 {
            return Err(StoreError::Conflict(format!(
                "a workspace can have at most {max} custom domains"
            )));
        }
        let token = random_secret("")
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(32)
            .collect::<String>();
        let row: Row = sqlx::query_as(&format!(
            "INSERT INTO tenant_domains (domain, verify_token, created_at, neutral_record) \
             VALUES ($1, $2, $3, true) \
             RETURNING {COLUMNS}"
        ))
        .bind(domain)
        .bind(&token)
        .bind(now())
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| on_unique(e, || format!("{domain} was already added")))?;
        tx.commit().await?;
        Ok(from_row(row))
    }

    pub async fn list_domains(&self) -> Result<Vec<TenantDomain>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let rows: Vec<Row> = sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM tenant_domains ORDER BY created_at, domain"
        ))
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows.into_iter().map(from_row).collect())
    }

    pub async fn get_domain(&self, domain: &str) -> Result<TenantDomain, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row: Option<Row> = sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM tenant_domains WHERE domain = $1"
        ))
        .bind(domain)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(from_row).ok_or(StoreError::NotFound("domain"))
    }

    pub async fn delete_domain(&self, domain: &str) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        let n = sqlx::query("DELETE FROM tenant_domains WHERE domain = $1")
            .bind(domain)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        if n == 0 {
            return Err(StoreError::NotFound("domain"));
        }
        Ok(())
    }

    /// Records a check: verified (from now on) or the reason it isn't. A
    /// failed check never un-verifies a domain (a resolver hiccup mustn't
    /// take it offline); deleting the domain does.
    /// Another tenant already holding it verified is a conflict.
    pub async fn record_domain_check(
        &self,
        domain: &str,
        verified: bool,
        error: Option<&str>,
    ) -> Result<TenantDomain, StoreError> {
        let mut tx = self.pg_tx().await?;
        let at = now();
        let row: Option<Row> = sqlx::query_as(&format!(
            "UPDATE tenant_domains SET checked_at = $2, last_error = $3, \
             verified_at = CASE WHEN $4 THEN COALESCE(verified_at, $2) ELSE verified_at END \
             WHERE domain = $1 RETURNING {COLUMNS}"
        ))
        .bind(domain)
        .bind(at)
        .bind(error)
        .bind(verified)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| {
            on_unique(e, || {
                format!("{domain} is already verified for another workspace")
            })
        })?;
        tx.commit().await?;
        row.map(from_row).ok_or(StoreError::NotFound("domain"))
    }
}

impl OperatorStore {
    /// The slug of the tenant serving `domain`, if one has it verified.
    pub async fn verified_domain_tenant(&self, domain: &str) -> Result<Option<String>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT t.slug FROM tenant_domains d JOIN tenants t ON t.id = d.tenant_id              WHERE d.domain = $1 AND d.verified_at IS NOT NULL",
        )
        .bind(domain)
        .fetch_optional(self.pool())
        .await?)
    }

    /// The tenant's first verified domain: its canonical host.
    pub async fn primary_domain(&self, tenant: TenantId) -> Result<Option<String>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT domain FROM tenant_domains WHERE tenant_id = $1 AND verified_at IS NOT NULL \
             ORDER BY verified_at, domain LIMIT 1",
        )
        .bind(tenant.0.to_string())
        .fetch_optional(self.pool())
        .await?)
    }

    /// Unverified claims younger than `since`, to check again.
    pub async fn domains_to_check(
        &self,
        since: DateTime<Utc>,
    ) -> Result<Vec<(TenantId, String)>, StoreError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT tenant_id, domain FROM tenant_domains \
             WHERE verified_at IS NULL AND created_at > $1 ORDER BY created_at LIMIT 500",
        )
        .bind(since)
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|(t, d)| Ok((TenantId(crate::parse_id(&t)?), d)))
            .collect()
    }

    /// Deletes claims never verified since `before`.
    pub async fn prune_unverified_domains(&self, before: DateTime<Utc>) -> Result<u64, StoreError> {
        Ok(
            sqlx::query("DELETE FROM tenant_domains WHERE verified_at IS NULL AND created_at < $1")
                .bind(before)
                .execute(self.pool())
                .await?
                .rows_affected(),
        )
    }
}
