//! Operator-level data (hosted mode): tenants, operator tokens, and lookups
//! made before a request's tenant is known. Runs as `forge_operator`, which
//! bypasses row-level security, so every query here names its tenant or is
//! deliberately global.

use std::time::Duration;

use chrono::{DateTime, Utc};
use forge_core::{
    validate_tenant_slug, Tenant, TenantId, TenantPolicy, TenantStatus, ValidationErrors,
};
use serde::Serialize;
use uuid::Uuid;

use crate::api_keys::{random_secret, KeyRow, PG_COLUMNS as KEY_COLUMNS};
use crate::{from_json, key_hash, now, on_unique, parse_id, to_json, ApiKey, Store, StoreError};

/// Every operator token starts with this.
pub const OPERATOR_TOKEN_PREFIX: &str = "mcpop_";
/// What an operator token may be allowed to do.
pub const OPERATOR_SCOPES: &[&str] = &[
    "tenants:read",
    "tenants:write",
    "secrets:write",
    "keys:write",
    "calls:read",
    "tokens:write",
    "templates:read",
    "templates:write",
    "members:write",
    "grants:write",
    "audit:read",
    "usage:read",
    "webhooks:write",
    "signing-keys:write",
    "credentials:write",
    "projects:write",
];
const SHOWN_CHARS: usize = 14;

/// Create payload for a tenant.
#[derive(Debug, Clone)]
pub struct NewTenant {
    pub slug: String,
    pub name: String,
    pub external_ref: Option<String>,
    pub policy: TenantPolicy,
    pub subdomain_enabled: bool,
    /// The tenant admin's starting choice of sign-in methods.
    pub inbound_choice: forge_core::InboundChoice,
}

/// Fields to change on a tenant; `None` keeps the current value.
#[derive(Debug, Clone, Default)]
pub struct TenantPatch {
    pub name: Option<String>,
    /// `Some(None)` clears it.
    pub external_ref: Option<Option<String>>,
    pub policy: Option<TenantPolicy>,
    pub subdomain_enabled: Option<bool>,
}

/// A control-plane credential (never the token itself).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OperatorToken {
    pub id: Uuid,
    pub name: String,
    pub prefix: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

impl OperatorToken {
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

#[derive(sqlx::FromRow)]
struct TenantRow {
    id: String,
    slug: String,
    name: String,
    status: String,
    external_ref: Option<String>,
    policy: String,
    subdomain_enabled: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    suspended_at: Option<DateTime<Utc>>,
}

impl TryFrom<TenantRow> for Tenant {
    type Error = StoreError;
    fn try_from(r: TenantRow) -> Result<Self, StoreError> {
        Ok(Tenant {
            id: TenantId(parse_id(&r.id)?),
            slug: r.slug,
            name: r.name,
            status: r.status.parse().map_err(StoreError::Corrupt)?,
            external_ref: r.external_ref,
            policy: from_json(&r.policy, "tenant policy")?,
            subdomain_enabled: r.subdomain_enabled,
            created_at: r.created_at,
            updated_at: r.updated_at,
            suspended_at: r.suspended_at,
        })
    }
}

const TENANT_COLUMNS: &str =
    "id, slug, name, status, external_ref, policy, subdomain_enabled, created_at, updated_at, suspended_at";

#[derive(sqlx::FromRow)]
struct TokenRow {
    id: String,
    name: String,
    prefix: String,
    scopes: String,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
}

impl TryFrom<TokenRow> for OperatorToken {
    type Error = StoreError;
    fn try_from(r: TokenRow) -> Result<Self, StoreError> {
        Ok(OperatorToken {
            id: parse_id(&r.id)?,
            name: r.name,
            prefix: r.prefix,
            scopes: from_json(&r.scopes, "token scopes")?,
            expires_at: r.expires_at,
            created_at: r.created_at,
            last_used_at: r.last_used_at,
        })
    }
}

/// `external_ref` of the operator's built-in home tenant ("My projects"),
/// left out of [`OperatorStore::list_tenants`].
pub const HOME_REF: &str = "mcp-forge:home";

const TOKEN_COLUMNS: &str = "id, name, prefix, scopes, expires_at, created_at, last_used_at";

fn conflict_msg(e: &sqlx::Error) -> String {
    match e {
        sqlx::Error::Database(d) if d.constraint().is_some_and(|c| c.contains("external_ref")) => {
            "another tenant has this external_ref".into()
        }
        _ => "a tenant with this slug already exists".into(),
    }
}

fn validate_name(name: &str) -> Result<(), ValidationErrors> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 200 {
        return Err(ValidationErrors::single(
            "name",
            "must be 1 to 200 characters",
        ));
    }
    Ok(())
}

/// The handle for operator-level data. Only on hosted stores.
#[derive(Clone, Debug)]
pub struct OperatorStore {
    store: Store,
}

impl Store {
    /// Tenants and operator tokens.
    ///
    /// # Panics
    /// On a self-hosted store.
    pub fn operator(&self) -> OperatorStore {
        assert!(self.is_hosted(), "Store::operator on a self-hosted store");
        OperatorStore {
            store: self.clone(),
        }
    }
}

impl OperatorStore {
    pub(crate) fn pool(&self) -> &sqlx::PgPool {
        self.store
            .operator_pool()
            .expect("OperatorStore exists only on hosted stores")
    }

    /// Creates a tenant with its wrapped data key.
    pub async fn create_tenant(
        &self,
        t: &NewTenant,
        data_key: &[u8],
        data_key_kek: &str,
    ) -> Result<Tenant, StoreError> {
        let tenant = new_tenant_row(t)?;
        insert_tenant(self.pool(), &tenant, t, data_key, data_key_kek).await?;
        Ok(tenant)
    }

    /// Creates a tenant and its first admin in one transaction, so a
    /// failure leaves neither: a member bound to a fresh identity from
    /// `issuer` with subject `{tenant_id}:{member_id}` (no email or subject
    /// of its own, so no other sign-in can claim it), a password account
    /// under `login`, and an invite link. Returns the tenant, the member id
    /// and the link `(secret, expires_at)`, shown only now.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_tenant_with_admin(
        &self,
        t: &NewTenant,
        data_key: &[u8],
        data_key_kek: &str,
        login: &str,
        issuer: &str,
        by: &str,
    ) -> Result<(Tenant, Uuid, (String, DateTime<Utc>)), StoreError> {
        let tenant = new_tenant_row(t)?;
        let login = crate::tenant_users::validate_login(login)?;
        let member_id = Uuid::new_v4();
        let identity = Uuid::new_v4();
        let mut tx = self.pool().begin().await?;
        insert_tenant(&mut *tx, &tenant, t, data_key, data_key_kek).await?;
        crate::pg::set_tenant(&mut tx, tenant.id).await?;
        let ts = now();
        sqlx::query(
            "INSERT INTO identities (id, issuer, subject, created_at, last_login_at) \
             VALUES ($1, $2, $3, $4, $4)",
        )
        .bind(identity.to_string())
        .bind(issuer)
        .bind(format!("{}:{member_id}", tenant.id.0))
        .bind(ts)
        .execute(&mut *tx)
        .await?;
        crate::people::insert_local_member(
            &mut tx,
            member_id,
            identity,
            &login,
            forge_core::MemberRole::Admin,
            by,
        )
        .await?;
        let link =
            crate::local_accounts::insert_link(&mut tx, member_id, crate::LinkKind::Invite, by)
                .await?;
        tx.commit().await?;
        Ok((tenant, member_id, link))
    }

    pub async fn get_tenant(&self, id: TenantId) -> Result<Tenant, StoreError> {
        sqlx::query_as::<_, TenantRow>(&format!(
            "SELECT {TENANT_COLUMNS} FROM tenants WHERE id = $1"
        ))
        .bind(id.0.to_string())
        .fetch_optional(self.pool())
        .await?
        .ok_or(StoreError::NotFound("tenant"))?
        .try_into()
    }

    pub async fn tenant_by_slug(&self, slug: &str) -> Result<Tenant, StoreError> {
        sqlx::query_as::<_, TenantRow>(&format!(
            "SELECT {TENANT_COLUMNS} FROM tenants WHERE slug = $1"
        ))
        .bind(slug)
        .fetch_optional(self.pool())
        .await?
        .ok_or(StoreError::NotFound("tenant"))?
        .try_into()
    }

    /// The tenant with this `external_ref`, if any (the column is unique).
    pub async fn tenant_by_external_ref(&self, r: &str) -> Result<Option<Tenant>, StoreError> {
        sqlx::query_as::<_, TenantRow>(&format!(
            "SELECT {TENANT_COLUMNS} FROM tenants WHERE external_ref = $1"
        ))
        .bind(r)
        .fetch_optional(self.pool())
        .await?
        .map(Tenant::try_from)
        .transpose()
    }

    /// Tenants ordered by slug, after `after`, without the built-in home
    /// tenant; returns the next cursor when there may be more.
    pub async fn list_tenants(
        &self,
        after: Option<&str>,
        limit: u32,
    ) -> Result<(Vec<Tenant>, Option<String>), StoreError> {
        let limit = limit.clamp(1, 100);
        let rows = sqlx::query_as::<_, TenantRow>(&format!(
            "SELECT {TENANT_COLUMNS} FROM tenants \
             WHERE slug > $1 AND external_ref IS DISTINCT FROM $3 ORDER BY slug LIMIT $2"
        ))
        .bind(after.unwrap_or(""))
        .bind(i64::from(limit))
        .bind(HOME_REF)
        .fetch_all(self.pool())
        .await?;
        let tenants = rows
            .into_iter()
            .map(Tenant::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        let next =
            (tenants.len() == limit as usize).then(|| tenants[tenants.len() - 1].slug.clone());
        Ok((tenants, next))
    }

    pub async fn update_tenant(&self, id: TenantId, p: &TenantPatch) -> Result<Tenant, StoreError> {
        let mut t = self.get_tenant(id).await?;
        if let Some(n) = &p.name {
            validate_name(n)?;
            t.name = n.trim().to_owned();
        }
        if let Some(r) = &p.external_ref {
            t.external_ref = r.clone();
        }
        if let Some(pol) = &p.policy {
            pol.validate()?;
            t.policy = pol.clone();
        }
        if let Some(on) = p.subdomain_enabled {
            t.subdomain_enabled = on;
        }
        t.updated_at = now();
        sqlx::query(
            "UPDATE tenants SET name = $1, external_ref = $2, policy = $3, updated_at = $4, \
             subdomain_enabled = $6 WHERE id = $5",
        )
        .bind(&t.name)
        .bind(&t.external_ref)
        .bind(to_json(&t.policy))
        .bind(t.updated_at)
        .bind(id.0.to_string())
        .bind(t.subdomain_enabled)
        .execute(self.pool())
        .await
        .map_err(|e| {
            let msg = conflict_msg(&e);
            on_unique(e, || msg)
        })?;
        Ok(t)
    }

    pub async fn set_status(
        &self,
        id: TenantId,
        status: TenantStatus,
    ) -> Result<Tenant, StoreError> {
        let mut t = self.get_tenant(id).await?;
        t.status = status;
        t.updated_at = now();
        t.suspended_at = match status {
            TenantStatus::Active => None,
            _ => t.suspended_at.or(Some(t.updated_at)),
        };
        sqlx::query(
            "UPDATE tenants SET status = $1, updated_at = $2, suspended_at = $3 WHERE id = $4",
        )
        .bind(status.as_str())
        .bind(t.updated_at)
        .bind(t.suspended_at)
        .bind(id.0.to_string())
        .execute(self.pool())
        .await?;
        Ok(t)
    }

    /// Deletes tenants marked `deleting` longer than `grace` ago, with all
    /// their data (by cascade) and their data key. Returns how many went.
    pub async fn purge_deleted(&self, grace: Duration) -> Result<u64, StoreError> {
        let cutoff =
            now() - chrono::Duration::from_std(grace).unwrap_or(chrono::Duration::days(36_500));
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM tenants WHERE status = 'deleting' AND updated_at <= $1",
        )
        .bind(cutoff)
        .fetch_all(self.pool())
        .await?;
        // One at a time: a tenant others still depend on doesn't hold up the rest.
        let mut gone = 0;
        for id in ids {
            let done = sqlx::query("DELETE FROM tenants WHERE id = $1 AND status = 'deleting'")
                .bind(&id)
                .execute(self.pool())
                .await;
            match done {
                Ok(r) => gone += r.rows_affected(),
                Err(e) => {
                    tracing::error!(tenant = %id, error = %e, "could not purge a deleted tenant")
                }
            }
        }
        Ok(gone)
    }

    /// The tenant's wrapped data key and the id of the key that wrapped it.
    pub async fn tenant_data_key(&self, id: TenantId) -> Result<(Vec<u8>, String), StoreError> {
        sqlx::query_as::<_, (Vec<u8>, String)>(
            "SELECT data_key, data_key_kek FROM tenants WHERE id = $1",
        )
        .bind(id.0.to_string())
        .fetch_optional(self.pool())
        .await?
        .ok_or(StoreError::NotFound("tenant"))
    }

    /// The tenant that owns a project.
    pub async fn project_tenant(&self, project_id: Uuid) -> Result<TenantId, StoreError> {
        let (t,): (String,) = sqlx::query_as("SELECT tenant_id FROM projects WHERE id = $1")
            .bind(project_id.to_string())
            .fetch_optional(self.pool())
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        Ok(TenantId(parse_id(&t)?))
    }

    /// The tenant and key an MCP access key belongs to (expired keys
    /// included: the caller decides). Doesn't record a use: call
    /// [`Self::touch_api_key`] once the key is accepted.
    pub async fn resolve_api_key(
        &self,
        secret: &str,
    ) -> Result<Option<(TenantId, ApiKey)>, StoreError> {
        if !secret.starts_with(crate::KEY_PREFIX) {
            return Ok(None);
        }
        #[derive(sqlx::FromRow)]
        struct Row {
            tenant_id: String,
            #[sqlx(flatten)]
            key: KeyRow,
        }
        let row = sqlx::query_as::<_, Row>(&format!(
            "SELECT tenant_id, {KEY_COLUMNS} FROM api_keys WHERE key_hash = $1"
        ))
        .bind(key_hash(secret))
        .fetch_optional(self.pool())
        .await?;
        let Some(row) = row else { return Ok(None) };
        let tenant = TenantId(parse_id(&row.tenant_id)?);
        let key = ApiKey::try_from(row.key)?;
        Ok(Some((tenant, key)))
    }

    /// Records that `key` was just used (at most once a minute).
    pub async fn touch_api_key(&self, key: &ApiKey) -> Result<(), StoreError> {
        let ts = now();
        if key
            .last_used_at
            .is_none_or(|t| ts - t > chrono::Duration::seconds(60))
        {
            sqlx::query("UPDATE api_keys SET last_used_at = $1 WHERE id = $2")
                .bind(ts)
                .bind(key.id.to_string())
                .execute(self.pool())
                .await?;
        }
        Ok(())
    }

    /// Creates an operator token; the returned string is the token, shown once.
    pub async fn create_operator_token(
        &self,
        name: &str,
        scopes: &[&str],
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<(OperatorToken, String), StoreError> {
        let mut errs = ValidationErrors::default();
        if !forge_core::is_valid_name(name) {
            errs.push("name", "must be letters, digits, `_` or `-`");
        }
        if scopes.is_empty() {
            errs.push("scopes", "name at least one scope");
        }
        for (i, s) in scopes.iter().enumerate() {
            if !OPERATOR_SCOPES.contains(s) {
                errs.push(
                    format!("scopes[{i}]"),
                    format!("unknown scope; use one of {}", OPERATOR_SCOPES.join(", ")),
                );
            }
        }
        errs.into_result()?;
        let ts = now();
        let secret = random_secret(OPERATOR_TOKEN_PREFIX);
        let mut scopes: Vec<String> = scopes.iter().map(|s| (*s).to_owned()).collect();
        scopes.sort();
        scopes.dedup();
        let tok = OperatorToken {
            id: Uuid::new_v4(),
            name: name.to_owned(),
            prefix: secret.chars().take(SHOWN_CHARS).collect(),
            scopes,
            expires_at,
            created_at: ts,
            last_used_at: None,
        };
        sqlx::query(&format!(
            "INSERT INTO operator_tokens ({TOKEN_COLUMNS}, token_hash) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)"
        ))
        .bind(tok.id.to_string())
        .bind(&tok.name)
        .bind(&tok.prefix)
        .bind(to_json(&tok.scopes))
        .bind(tok.expires_at)
        .bind(tok.created_at)
        .bind(tok.last_used_at)
        .bind(key_hash(&secret))
        .execute(self.pool())
        .await
        .map_err(|e| on_unique(e, || format!("a token named `{name}` already exists")))?;
        Ok((tok, secret))
    }

    /// Every operator token, by name (never the token itself).
    pub async fn list_operator_tokens(&self) -> Result<Vec<OperatorToken>, StoreError> {
        sqlx::query_as::<_, TokenRow>(&format!(
            "SELECT {TOKEN_COLUMNS} FROM operator_tokens ORDER BY name"
        ))
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(OperatorToken::try_from)
        .collect()
    }

    pub async fn get_operator_token(&self, id: Uuid) -> Result<OperatorToken, StoreError> {
        sqlx::query_as::<_, TokenRow>(&format!(
            "SELECT {TOKEN_COLUMNS} FROM operator_tokens WHERE id = $1"
        ))
        .bind(id.to_string())
        .fetch_optional(self.pool())
        .await?
        .ok_or(StoreError::NotFound("token"))?
        .try_into()
    }

    /// Gives the token a new secret (returned, shown once) and expiry; the
    /// old secret stops working. `expected_scopes` are the ones the caller
    /// was checked against: a token that changed meanwhile is a conflict.
    pub async fn regenerate_operator_token(
        &self,
        id: Uuid,
        expected_scopes: &[String],
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<(OperatorToken, String), StoreError> {
        let secret = random_secret(OPERATOR_TOKEN_PREFIX);
        let row = sqlx::query_as::<_, TokenRow>(&format!(
            "UPDATE operator_tokens SET token_hash = $3, prefix = $4, expires_at = $5, \
             last_used_at = NULL WHERE id = $1 AND scopes = $2 RETURNING {TOKEN_COLUMNS}"
        ))
        .bind(id.to_string())
        .bind(to_json(&expected_scopes))
        .bind(key_hash(&secret))
        .bind(secret.chars().take(SHOWN_CHARS).collect::<String>())
        .bind(expires_at)
        .fetch_optional(self.pool())
        .await?;
        match row {
            Some(r) => Ok((r.try_into()?, secret)),
            None => {
                self.get_operator_token(id).await?;
                Err(StoreError::Conflict(
                    "this token changed meanwhile; try again".into(),
                ))
            }
        }
    }

    /// Deletes the token: it stops working at once.
    pub async fn delete_operator_token(&self, id: Uuid) -> Result<(), StoreError> {
        let r = sqlx::query("DELETE FROM operator_tokens WHERE id = $1")
            .bind(id.to_string())
            .execute(self.pool())
            .await?;
        if r.rows_affected() == 0 {
            return Err(StoreError::NotFound("token"));
        }
        Ok(())
    }

    /// The unexpired token `secret` is, if any. Records the use.
    pub async fn find_operator_token(
        &self,
        secret: &str,
    ) -> Result<Option<OperatorToken>, StoreError> {
        if !secret.starts_with(OPERATOR_TOKEN_PREFIX) {
            return Ok(None);
        }
        let row = sqlx::query_as::<_, TokenRow>(&format!(
            "SELECT {TOKEN_COLUMNS} FROM operator_tokens WHERE token_hash = $1"
        ))
        .bind(key_hash(secret))
        .fetch_optional(self.pool())
        .await?;
        let Some(mut tok) = row.map(OperatorToken::try_from).transpose()? else {
            return Ok(None);
        };
        let ts = now();
        if tok.expires_at.is_some_and(|e| e <= ts) {
            return Ok(None);
        }
        sqlx::query("UPDATE operator_tokens SET last_used_at = $1 WHERE id = $2")
            .bind(ts)
            .bind(tok.id.to_string())
            .execute(self.pool())
            .await?;
        tok.last_used_at = Some(ts);
        Ok(Some(tok))
    }
}

/// Holds a job's advisory lock on its own connection. Dropped without
/// [`release`](Self::release) (a panic), the connection is closed rather
/// than pooled, which releases the lock.
struct JobLock {
    conn: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
    key: i64,
}

impl JobLock {
    async fn release(mut self) -> Result<(), StoreError> {
        let mut conn = self.conn.take().expect("released once");
        let r: Result<bool, sqlx::Error> = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(self.key)
            .fetch_one(&mut *conn)
            .await;
        if r.is_err() {
            // Unknown state: don't pool a connection that may hold the lock.
            drop(conn.detach());
        }
        r.map(|_| ()).map_err(StoreError::from)
    }
}

impl Drop for JobLock {
    fn drop(&mut self) {
        if let Some(c) = self.conn.take() {
            drop(c.detach());
        }
    }
}

/// A stable 64-bit key for a job name (FNV-1a), the same on every node.
fn job_key(name: &str) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h as i64
}

impl OperatorStore {
    /// Runs `f` if no other node is running job `name` right now
    /// (`pg_try_advisory_lock`); `None` when another node has it.
    pub async fn run_locked<F, Fut, T>(&self, name: &str, f: F) -> Result<Option<T>, StoreError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let key = job_key(name);
        let mut conn = self.pool().acquire().await?;
        let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(key)
            .fetch_one(&mut *conn)
            .await?;
        if !got {
            return Ok(None);
        }
        let lock = JobLock {
            conn: Some(conn),
            key,
        };
        let out = f().await;
        lock.release().await?;
        Ok(Some(out))
    }
}

/// A new, active tenant from `t`, validated.
fn new_tenant_row(t: &NewTenant) -> Result<Tenant, StoreError> {
    validate_tenant_slug(&t.slug)?;
    validate_name(&t.name)?;
    t.policy.validate()?;
    let ts = now();
    Ok(Tenant {
        id: TenantId(Uuid::new_v4()),
        slug: t.slug.clone(),
        name: t.name.trim().to_owned(),
        status: TenantStatus::Active,
        external_ref: t.external_ref.clone(),
        policy: t.policy.clone(),
        subdomain_enabled: t.subdomain_enabled,
        created_at: ts,
        updated_at: ts,
        suspended_at: None,
    })
}

async fn insert_tenant(
    db: impl sqlx::PgExecutor<'_>,
    tenant: &Tenant,
    t: &NewTenant,
    data_key: &[u8],
    data_key_kek: &str,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO tenants (id, slug, name, status, external_ref, policy, data_key, data_key_kek, \
         created_at, updated_at, subdomain_enabled, inbound_choice) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(tenant.id.0.to_string())
    .bind(&tenant.slug)
    .bind(&tenant.name)
    .bind(tenant.status.as_str())
    .bind(&tenant.external_ref)
    .bind(to_json(&tenant.policy))
    .bind(data_key)
    .bind(data_key_kek)
    .bind(tenant.created_at)
    .bind(tenant.updated_at)
    .bind(tenant.subdomain_enabled)
    .bind(to_json(&t.inbound_choice))
    .execute(db)
    .await
    .map_err(|e| {
        let msg = conflict_msg(&e);
        on_unique(e, || msg)
    })?;
    Ok(())
}
