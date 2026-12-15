use crate::tenant::TenantStore;
use chrono::{DateTime, Duration, Utc};
use forge_core::{is_valid_name, ValidationErrors, MAX_NAME_LEN};
use ring::digest::{digest, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{from_json, now, on_unique, parse_id, to_json, Store, StoreError};

/// Every key starts with this, so it's recognisable (and scannable) as an
/// mcp-forge key.
pub const KEY_PREFIX: &str = "mcpf_";
/// Characters of the key kept in clear to recognise it in lists.
const SHOWN_CHARS: usize = 12;
/// `last_used_at` is only rewritten when older than this, to spare writes.
const TOUCH_SECS: i64 = 60;

/// Who a key belongs to; ownerless keys are the older, project-level ones.
/// JSON: `{"member": id}` or `{"user": id}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyOwner {
    Member(Uuid),
    User(Uuid),
}

/// An access key for one project's `/mcp` endpoint (never the key itself).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApiKey {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    /// The key's first characters (`mcpf_AbCdEfG`), to tell keys apart.
    pub prefix: String,
    /// Tools the key may list and call; `None` = every tool agents can see.
    pub tools: Option<Vec<String>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<String>,
    pub last_used_at: Option<DateTime<Utc>>,
    /// Hosted mode only; `None` on self-hosted installs.
    pub owner: Option<KeyOwner>,
}

impl ApiKey {
    pub fn expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|e| e <= now)
    }

    pub fn allows(&self, tool: &str) -> bool {
        self.tools
            .as_ref()
            .is_none_or(|t| t.iter().any(|n| n == tool))
    }
}

/// Create payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ApiKeyInput {
    pub name: String,
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

impl ApiKeyInput {
    pub fn validate(&self, now: DateTime<Utc>) -> Result<(), ValidationErrors> {
        let mut errs = ValidationErrors::default();
        if !is_valid_name(&self.name) {
            errs.push(
                "name",
                format!("must be 1–{MAX_NAME_LEN} characters of a-z, A-Z, 0-9, _ or -"),
            );
        }
        if let Some(tools) = &self.tools {
            if tools.is_empty() {
                errs.push("tools", "pick at least one tool, or allow all tools");
            }
            for (i, t) in tools.iter().enumerate() {
                if !is_valid_name(t) {
                    errs.push(format!("tools[{i}]"), "is not a valid tool name");
                }
            }
        }
        if self.expires_at.is_some_and(|e| e <= now) {
            errs.push("expires_at", "must be in the future");
        }
        errs.into_result()
    }
}

/// SHA-256 of a key, hex. Keys carry 256 random bits, so a fast hash is
/// enough (no password hashing needed).
pub fn key_hash(key: &str) -> String {
    digest(&SHA256, key.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `prefix` + 32 random bytes as URL-safe base64 (no padding).
pub(crate) fn random_secret(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("system randomness");
    // URL-safe base64 without padding.
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::from(prefix);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            out.push(T[((acc >> bits) & 63) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(T[((acc << (6 - bits)) & 63) as usize] as char);
    }
    out
}

#[derive(sqlx::FromRow)]
pub(crate) struct KeyRow {
    id: String,
    project_id: String,
    name: String,
    prefix: String,
    tools: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    created_by: Option<String>,
    last_used_at: Option<DateTime<Utc>>,
    // Only Postgres has these columns.
    #[sqlx(default)]
    owner_member_id: Option<String>,
    #[sqlx(default)]
    owner_user_id: Option<String>,
}

impl TryFrom<KeyRow> for ApiKey {
    type Error = StoreError;
    fn try_from(r: KeyRow) -> Result<Self, StoreError> {
        Ok(ApiKey {
            id: parse_id(&r.id)?,
            project_id: parse_id(&r.project_id)?,
            name: r.name,
            prefix: r.prefix,
            tools: r
                .tools
                .as_deref()
                .map(|t| from_json(t, "api key tools"))
                .transpose()?,
            expires_at: r.expires_at,
            created_at: r.created_at,
            created_by: r.created_by,
            last_used_at: r.last_used_at,
            owner: match (r.owner_member_id, r.owner_user_id) {
                (Some(m), _) => Some(KeyOwner::Member(parse_id(&m)?)),
                (None, Some(u)) => Some(KeyOwner::User(parse_id(&u)?)),
                (None, None) => None,
            },
        })
    }
}

pub(crate) const COLUMNS: &str =
    "id, project_id, name, prefix, tools, expires_at, created_at, created_by, last_used_at";
/// [`COLUMNS`] plus the owner columns of the Postgres schema.
#[cfg_attr(not(feature = "pg"), allow(dead_code))]
pub(crate) const PG_COLUMNS: &str = "id, project_id, name, prefix, tools, expires_at, created_at, \
     created_by, last_used_at, owner_member_id, owner_user_id";

impl Store {
    /// The key `secret` belongs to, if any (expired keys included: the
    /// caller decides). Records the use.
    pub async fn find_api_key(&self, secret: &str) -> Result<Option<ApiKey>, StoreError> {
        if !secret.starts_with(KEY_PREFIX) {
            return Ok(None);
        }
        let row = sqlx::query_as::<_, KeyRow>(&format!(
            "SELECT {COLUMNS} FROM api_keys WHERE key_hash = $1"
        ))
        .bind(key_hash(secret))
        .fetch_optional(self.sqlite("access key lookup")?)
        .await?;
        let Some(key) = row.map(ApiKey::try_from).transpose()? else {
            return Ok(None);
        };
        let ts = now();
        if key
            .last_used_at
            .is_none_or(|t| ts - t > Duration::seconds(TOUCH_SECS))
        {
            sqlx::query("UPDATE api_keys SET last_used_at = $1 WHERE id = $2")
                .bind(ts)
                .bind(key.id.to_string())
                .execute(self.sqlite("access key lookup")?)
                .await?;
        }
        Ok(Some(key))
    }
}

impl TenantStore {
    /// Creates a key; the returned string is the key itself, shown once.
    pub async fn create_api_key(
        &self,
        project_id: Uuid,
        input: &ApiKeyInput,
        created_by: Option<&str>,
        owner: Option<KeyOwner>,
    ) -> Result<(ApiKey, String), StoreError> {
        let ts = now();
        input.validate(ts)?;
        self.ensure_project(project_id).await?;
        let secret = random_secret(KEY_PREFIX);
        let key = ApiKey {
            id: Uuid::new_v4(),
            project_id,
            name: input.name.clone(),
            prefix: secret.chars().take(SHOWN_CHARS).collect(),
            tools: input.tools.clone(),
            expires_at: input.expires_at,
            created_at: ts,
            created_by: created_by.map(str::to_owned),
            last_used_at: None,
            owner,
        };
        self.insert_key(&key, &key_hash(&secret)).await?;
        Ok((key, secret))
    }

    /// Inserts `key` with the stored `hash` of its secret.
    async fn insert_key(&self, key: &ApiKey, hash: &str) -> Result<(), StoreError> {
        let (owner_member, owner_user) = match key.owner {
            Some(KeyOwner::Member(id)) => (Some(id.to_string()), None),
            Some(KeyOwner::User(id)) => (None, Some(id.to_string())),
            None => (None, None),
        };
        with_db!(self, |conn| {
            let sql = if PG {
                "INSERT INTO api_keys (id, project_id, name, prefix, tools, expires_at, created_at, \
                 created_by, last_used_at, key_hash, owner_member_id, owner_user_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)"
            } else {
                "INSERT INTO api_keys (id, project_id, name, prefix, tools, expires_at, created_at, \
                 created_by, last_used_at, key_hash) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"
            };
            let q = sqlx::query(sql)
                .bind(key.id.to_string())
                .bind(key.project_id.to_string())
                .bind(&key.name)
                .bind(&key.prefix)
                .bind(key.tools.as_ref().map(to_json))
                .bind(key.expires_at)
                .bind(key.created_at)
                .bind(&key.created_by)
                .bind(key.last_used_at)
                .bind(hash);
            let q = if PG {
                q.bind(&owner_member).bind(&owner_user)
            } else {
                q
            };
            q.execute(&mut *conn)
                .await
                .map_err(|e| {
                    on_unique(e, || {
                        format!("a key named `{}` already exists in this project", key.name)
                    })
                })?
                .rows_affected()
        });
        Ok(())
    }

    /// The project's keys with their stored hashes, for carrying them into
    /// another store ([`Self::insert_api_key_hashed`]).
    pub async fn api_key_hashes(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<(ApiKey, String)>, StoreError> {
        let keys = self.list_api_keys(project_id).await?;
        let hashes: Vec<(String, String)> = with_db!(self, |conn| sqlx::query_as(
            "SELECT id, key_hash FROM api_keys WHERE project_id = $1"
        )
        .bind(project_id.to_string())
        .fetch_all(&mut *conn)
        .await?);
        keys.into_iter()
            .map(|k| {
                let h = hashes
                    .iter()
                    .find(|(id, _)| *id == k.id.to_string())
                    .map(|(_, h)| h.clone())
                    .ok_or(StoreError::NotFound("api key"))?;
                Ok((k, h))
            })
            .collect()
    }

    /// A copy of `src` in `project_id` (a new id; name, prefix, tools,
    /// expiry, creator and owner kept) that the same secret unlocks.
    pub async fn insert_api_key_hashed(
        &self,
        project_id: Uuid,
        src: &ApiKey,
        hash: &str,
    ) -> Result<ApiKey, StoreError> {
        self.ensure_project(project_id).await?;
        let key = ApiKey {
            id: Uuid::new_v4(),
            project_id,
            last_used_at: None,
            ..src.clone()
        };
        self.insert_key(&key, hash).await?;
        Ok(key)
    }

    pub async fn list_api_keys(&self, project_id: Uuid) -> Result<Vec<ApiKey>, StoreError> {
        self.ensure_project(project_id).await?;
        with_db!(self, |conn| sqlx::query_as::<_, KeyRow>(&format!(
            "SELECT {} FROM api_keys WHERE project_id = $1 ORDER BY lower(name)",
            if PG { PG_COLUMNS } else { COLUMNS }
        ))
        .bind(project_id.to_string())
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(ApiKey::try_from)
        .collect())
    }

    /// Sets (or clears) when a key stops working.
    pub async fn set_api_key_expiry(
        &self,
        id: Uuid,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<(), StoreError> {
        let done = with_db!(self, |conn| sqlx::query(
            "UPDATE api_keys SET expires_at = $1 WHERE id = $2"
        )
        .bind(expires_at)
        .bind(id.to_string())
        .execute(&mut *conn)
        .await?
        .rows_affected());
        if done == 0 {
            return Err(StoreError::NotFound("access key"));
        }
        Ok(())
    }

    pub async fn delete_api_key(&self, project_id: Uuid, id: Uuid) -> Result<(), StoreError> {
        let done = with_db!(self, |conn| sqlx::query(
            "DELETE FROM api_keys WHERE project_id = $1 AND id = $2"
        )
        .bind(project_id.to_string())
        .bind(id.to_string())
        .execute(&mut *conn)
        .await?
        .rows_affected());
        if done == 0 {
            return Err(StoreError::NotFound("access key"));
        }
        Ok(())
    }

    /// Deletes a key of this tenant by id alone (the operator API names
    /// keys without their project).
    pub async fn delete_api_key_by_id(&self, id: Uuid) -> Result<(), StoreError> {
        let done = with_db!(self, |conn| sqlx::query(
            "DELETE FROM api_keys WHERE id = $1"
        )
        .bind(id.to_string())
        .execute(&mut *conn)
        .await?
        .rows_affected());
        if done == 0 {
            return Err(StoreError::NotFound("access key"));
        }
        Ok(())
    }
}
