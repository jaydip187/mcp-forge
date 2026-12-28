//! Storage for mcp-forge's own OAuth server (sign-in for `/mcp`): registered
//! clients and approved grants. Tokens are kept as SHA-256 only.

use crate::tenant::TenantStore;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::api_keys::{key_hash, random_secret};
use crate::{from_json, now, parse_id, to_json, Store, StoreError};

/// Access tokens start with this, refresh tokens with [`REFRESH_PREFIX`].
pub const ACCESS_PREFIX: &str = "mcpo_";
pub const REFRESH_PREFIX: &str = "mcpr_";
const CLIENT_PREFIX: &str = "mcpc_";
const SECRET_PREFIX: &str = "mcps_";
/// Registration is open, so the number of clients is capped; old clients
/// that never got a grant make room first.
const MAX_CLIENTS: i64 = 500;
const TOUCH_SECS: i64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OAuthClient {
    pub client_id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
    /// `none`, `client_secret_post` or `client_secret_basic`.
    pub auth_method: String,
    pub created_at: DateTime<Utc>,
    /// For an app known by a client ID document: until when the stored copy
    /// is fresh. `None` for apps that registered themselves.
    #[serde(skip)]
    pub document_until: Option<DateTime<Utc>>,
}

/// A connection someone approved, as the UI lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OAuthGrant {
    pub id: Uuid,
    pub client_id: String,
    pub client_name: String,
    pub project_id: Uuid,
    pub approved_by: Option<String>,
    /// The signed-in person who approved it (hosted mode).
    pub subject: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub access_expires_at: DateTime<Utc>,
    pub refresh_expires_at: DateTime<Utc>,
}

/// Fresh tokens for a grant (the only time they exist in clear).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedTokens {
    pub grant: OAuthGrant,
    pub access_token: String,
    pub refresh_token: String,
}

#[derive(sqlx::FromRow)]
struct ClientRow {
    client_id: String,
    secret_hash: Option<String>,
    name: String,
    redirect_uris: String,
    auth_method: String,
    created_at: DateTime<Utc>,
    document_until: Option<DateTime<Utc>>,
}

impl ClientRow {
    fn into_client(self) -> Result<(OAuthClient, Option<String>), StoreError> {
        Ok((
            OAuthClient {
                client_id: self.client_id,
                name: self.name,
                redirect_uris: from_json(&self.redirect_uris, "client redirect URIs")?,
                auth_method: self.auth_method,
                created_at: self.created_at,
                document_until: self.document_until,
            },
            self.secret_hash,
        ))
    }
}

#[derive(sqlx::FromRow)]
struct GrantRow {
    id: String,
    client_id: String,
    client_name: String,
    project_id: String,
    approved_by: Option<String>,
    subject: Option<String>,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    access_expires_at: DateTime<Utc>,
    refresh_expires_at: DateTime<Utc>,
}

impl TryFrom<GrantRow> for OAuthGrant {
    type Error = StoreError;
    fn try_from(r: GrantRow) -> Result<Self, StoreError> {
        Ok(OAuthGrant {
            id: parse_id(&r.id)?,
            client_id: r.client_id,
            client_name: r.client_name,
            project_id: parse_id(&r.project_id)?,
            approved_by: r.approved_by,
            subject: r.subject.as_deref().map(parse_id).transpose()?,
            created_at: r.created_at,
            last_used_at: r.last_used_at,
            access_expires_at: r.access_expires_at,
            refresh_expires_at: r.refresh_expires_at,
        })
    }
}

const GRANT_COLUMNS: &str =
    "g.id, g.client_id, c.name AS client_name, g.project_id, g.approved_by, g.subject, \
     g.created_at, g.last_used_at, g.access_expires_at, g.refresh_expires_at";

/// One grant, joined with its client's name, by a condition on one value.
macro_rules! grant_where {
    ($conn:expr, $cond:expr, $value:expr) => {
        sqlx::query_as::<_, GrantRow>(&format!(
            "SELECT {GRANT_COLUMNS} FROM oauth_grants g JOIN oauth_clients c ON c.client_id = g.client_id \
             WHERE {}",
            $cond
        ))
        .bind($value)
        .fetch_optional(&mut *$conn)
        .await?
        .map(OAuthGrant::try_from)
        .transpose()?
    };
}

/// Before a new client is added: drops day-old clients that never got a
/// grant, then refuses when the tenant is at its limit.
macro_rules! make_room {
    ($conn:expr, $ts:expr) => {
        sqlx::query("DELETE FROM oauth_clients WHERE created_at < $1 AND NOT granted")
            .bind($ts - Duration::days(1))
            .execute(&mut *$conn)
            .await?;
        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM oauth_clients")
            .fetch_one(&mut *$conn)
            .await?;
        if count >= MAX_CLIENTS {
            return Err(StoreError::Conflict(
                "too many registered clients; try again later".into(),
            ));
        }
    };
}

/// One client and its secret's hash.
macro_rules! client_by_id {
    ($conn:expr, $id:expr) => {
        sqlx::query_as::<_, ClientRow>(
            "SELECT client_id, secret_hash, name, redirect_uris, auth_method, created_at, document_until \
             FROM oauth_clients WHERE client_id = $1",
        )
        .bind($id)
        .fetch_optional(&mut *$conn)
        .await?
    };
}

impl Store {
    // Self-hosted callers: the single local tenant.

    pub async fn register_oauth_client(
        &self,
        name: &str,
        redirect_uris: &[String],
        auth_method: &str,
    ) -> Result<(OAuthClient, Option<String>), StoreError> {
        self.local()
            .register_oauth_client(name, redirect_uris, auth_method)
            .await
    }

    pub async fn get_oauth_client(
        &self,
        client_id: &str,
    ) -> Result<Option<(OAuthClient, Option<String>)>, StoreError> {
        self.local().get_oauth_client(client_id).await
    }

    pub async fn find_oauth_access(&self, token: &str) -> Result<Option<OAuthGrant>, StoreError> {
        self.local().find_oauth_access(token).await
    }

    pub async fn refresh_oauth_grant(
        &self,
        refresh_token: &str,
        client_id: &str,
        access_ttl: Duration,
        refresh_ttl: Duration,
    ) -> Result<Option<IssuedTokens>, StoreError> {
        self.local()
            .refresh_oauth_grant(refresh_token, client_id, access_ttl, refresh_ttl)
            .await
    }

    pub async fn revoke_oauth_token(&self, token: &str) -> Result<bool, StoreError> {
        self.local().revoke_oauth_token(token).await
    }
}

impl TenantStore {
    /// Registers a client. Confidential clients get a secret (returned
    /// once). Clients that never got a grant expire after a day.
    pub async fn register_oauth_client(
        &self,
        name: &str,
        redirect_uris: &[String],
        auth_method: &str,
    ) -> Result<(OAuthClient, Option<String>), StoreError> {
        let ts = now();
        let client = OAuthClient {
            client_id: random_secret(CLIENT_PREFIX),
            name: name.to_owned(),
            redirect_uris: redirect_uris.to_vec(),
            auth_method: auth_method.to_owned(),
            created_at: ts,
            document_until: None,
        };
        let secret = (auth_method != "none").then(|| random_secret(SECRET_PREFIX));
        with_db!(self, |conn| {
            make_room!(conn, ts);
            sqlx::query(
                "INSERT INTO oauth_clients (client_id, secret_hash, name, redirect_uris, auth_method, created_at, granted) \
                 VALUES ($1, $2, $3, $4, $5, $6, FALSE)",
            )
            .bind(&client.client_id)
            .bind(secret.as_deref().map(key_hash))
            .bind(&client.name)
            .bind(to_json(&client.redirect_uris))
            .bind(&client.auth_method)
            .bind(client.created_at)
            .execute(&mut *conn)
            .await?;
        });
        Ok((client, secret))
    }

    /// Keeps a copy of an app's client ID document, fresh until `until`.
    /// Counts and expires like a registered client.
    pub async fn save_document_client(
        &self,
        client_id: &str,
        name: &str,
        redirect_uris: &[String],
        until: DateTime<Utc>,
    ) -> Result<OAuthClient, StoreError> {
        let ts = now();
        let row = with_db!(self, |conn| {
            let known = sqlx::query(
                "UPDATE oauth_clients SET name = $1, redirect_uris = $2, document_until = $3, \
                 created_at = CASE WHEN granted THEN created_at ELSE $4 END \
                 WHERE client_id = $5 AND document_until IS NOT NULL",
            )
            .bind(name)
            .bind(to_json(&redirect_uris))
            .bind(until)
            .bind(ts)
            .bind(client_id)
            .execute(&mut *conn)
            .await?
            .rows_affected();
            if known == 0 {
                make_room!(conn, ts);
                // Two sign-ins may bring the same new app at once.
                sqlx::query(
                    "INSERT INTO oauth_clients (client_id, name, redirect_uris, auth_method, created_at, granted, document_until) \
                     VALUES ($1, $2, $3, 'none', $4, FALSE, $5) ON CONFLICT DO NOTHING",
                )
                .bind(client_id)
                .bind(name)
                .bind(to_json(&redirect_uris))
                .bind(ts)
                .bind(until)
                .execute(&mut *conn)
                .await?;
            }
            client_by_id!(conn, client_id)
        });
        let (client, _) = row.ok_or(StoreError::NotFound("client"))?.into_client()?;
        if client.document_until.is_none() {
            return Err(StoreError::Conflict(
                "a registered client has this ID".into(),
            ));
        }
        Ok(client)
    }

    /// Empties the copy of a document that is gone or no longer valid, so it
    /// isn't used again until [`save_document_client`](Self::save_document_client)
    /// brings a good one. Its connections stay.
    pub async fn withdraw_document_client(&self, client_id: &str) -> Result<(), StoreError> {
        with_db!(self, |conn| sqlx::query(
            "UPDATE oauth_clients SET redirect_uris = '[]' \
             WHERE client_id = $1 AND document_until IS NOT NULL"
        )
        .bind(client_id)
        .execute(&mut *conn)
        .await?
        .rows_affected());
        Ok(())
    }

    /// The client and its secret's hash (`None` for public clients).
    pub async fn get_oauth_client(
        &self,
        client_id: &str,
    ) -> Result<Option<(OAuthClient, Option<String>)>, StoreError> {
        with_db!(self, |conn| client_by_id!(conn, client_id))
            .map(ClientRow::into_client)
            .transpose()
    }

    /// The grant an access token belongs to, if it hasn't expired. Records the use.
    pub async fn find_oauth_access(&self, token: &str) -> Result<Option<OAuthGrant>, StoreError> {
        if !token.starts_with(ACCESS_PREFIX) {
            return Ok(None);
        }
        let ts = now();
        with_db!(self, |conn| {
            let Some(g) = grant_where!(conn, "g.access_hash = $1", key_hash(token)) else {
                return Ok(None);
            };
            if g.access_expires_at <= ts {
                return Ok(None);
            }
            if g.last_used_at
                .is_none_or(|t| ts - t > Duration::seconds(TOUCH_SECS))
            {
                sqlx::query("UPDATE oauth_grants SET last_used_at = $1 WHERE id = $2")
                    .bind(ts)
                    .bind(g.id.to_string())
                    .execute(&mut *conn)
                    .await?;
            }
            Ok(Some(g))
        })
    }

    /// Refresh grant: swaps both tokens (rotation). `None` if the refresh
    /// token is unknown, expired, or belongs to another client.
    pub async fn refresh_oauth_grant(
        &self,
        refresh_token: &str,
        client_id: &str,
        access_ttl: Duration,
        refresh_ttl: Duration,
    ) -> Result<Option<IssuedTokens>, StoreError> {
        let ts = now();
        let access = random_secret(ACCESS_PREFIX);
        let refresh = random_secret(REFRESH_PREFIX);
        let grant = with_db!(self, |conn| {
            let Some(g) = grant_where!(conn, "g.refresh_hash = $1", key_hash(refresh_token)) else {
                return Ok(None);
            };
            if g.client_id != client_id || g.refresh_expires_at <= ts {
                return Ok(None);
            }
            let done = sqlx::query(
                "UPDATE oauth_grants SET access_hash = $1, access_expires_at = $2, refresh_hash = $3, \
                 refresh_expires_at = $4, last_used_at = $5 WHERE id = $6 AND refresh_hash = $7",
            )
            .bind(key_hash(&access))
            .bind(ts + access_ttl)
            .bind(key_hash(&refresh))
            .bind(ts + refresh_ttl)
            .bind(ts)
            .bind(g.id.to_string())
            .bind(key_hash(refresh_token))
            .execute(&mut *conn)
            .await?;
            if done.rows_affected() == 0 {
                // Someone else used this refresh token at the same moment.
                return Ok(None);
            }
            grant_where!(conn, "g.id = $1", g.id.to_string())
        });
        Ok(Some(IssuedTokens {
            grant: grant.ok_or(StoreError::NotFound("grant"))?,
            access_token: access,
            refresh_token: refresh,
        }))
    }

    /// Revokes the grant an access or refresh token belongs to (RFC 7009:
    /// unknown tokens are not an error).
    pub async fn revoke_oauth_token(&self, token: &str) -> Result<bool, StoreError> {
        let h = key_hash(token);
        let done = with_db!(self, |conn| sqlx::query(
            "DELETE FROM oauth_grants WHERE access_hash = $1 OR refresh_hash = $2"
        )
        .bind(&h)
        .bind(&h)
        .execute(&mut *conn)
        .await?
        .rows_affected());
        Ok(done > 0)
    }

    /// Creates a grant with fresh tokens.
    pub async fn create_oauth_grant(
        &self,
        client_id: &str,
        project_id: Uuid,
        approved_by: Option<&str>,
        subject: Option<Uuid>,
        access_ttl: Duration,
        refresh_ttl: Duration,
    ) -> Result<IssuedTokens, StoreError> {
        let ts = now();
        let id = Uuid::new_v4();
        let access = random_secret(ACCESS_PREFIX);
        let refresh = random_secret(REFRESH_PREFIX);
        let grant = with_db!(self, |conn| {
            sqlx::query("UPDATE oauth_clients SET granted = TRUE WHERE client_id = $1")
                .bind(client_id)
                .execute(&mut *conn)
                .await?;
            sqlx::query(
                "INSERT INTO oauth_grants (id, client_id, project_id, approved_by, subject, access_hash, \
                 access_expires_at, refresh_hash, refresh_expires_at, created_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(id.to_string())
            .bind(client_id)
            .bind(project_id.to_string())
            .bind(approved_by)
            .bind(subject.map(|s| s.to_string()))
            .bind(key_hash(&access))
            .bind(ts + access_ttl)
            .bind(key_hash(&refresh))
            .bind(ts + refresh_ttl)
            .bind(ts)
            .execute(&mut *conn)
            .await?;
            grant_where!(conn, "g.id = $1", id.to_string())
        });
        Ok(IssuedTokens {
            grant: grant.ok_or(StoreError::NotFound("grant"))?,
            access_token: access,
            refresh_token: refresh,
        })
    }

    pub async fn list_oauth_grants(&self, project_id: Uuid) -> Result<Vec<OAuthGrant>, StoreError> {
        self.ensure_project(project_id).await?;
        with_db!(self, |conn| sqlx::query_as::<_, GrantRow>(&format!(
            "SELECT {GRANT_COLUMNS} FROM oauth_grants g JOIN oauth_clients c ON c.client_id = g.client_id \
             WHERE g.project_id = $1 ORDER BY g.created_at DESC"
        ))
        .bind(project_id.to_string())
        .fetch_all(&mut *conn)
        .await?)
        .into_iter()
        .map(OAuthGrant::try_from)
        .collect()
    }

    /// Every grant in this tenant, newest first.
    pub async fn list_tenant_grants(&self) -> Result<Vec<OAuthGrant>, StoreError> {
        with_db!(self, |conn| sqlx::query_as::<_, GrantRow>(&format!(
            "SELECT {GRANT_COLUMNS} FROM oauth_grants g JOIN oauth_clients c ON c.client_id = g.client_id \
             ORDER BY g.created_at DESC"
        ))
        .fetch_all(&mut *conn)
        .await?)
        .into_iter()
        .map(OAuthGrant::try_from)
        .collect()
    }

    pub async fn delete_oauth_grant(&self, project_id: Uuid, id: Uuid) -> Result<(), StoreError> {
        let done = with_db!(self, |conn| sqlx::query(
            "DELETE FROM oauth_grants WHERE project_id = $1 AND id = $2"
        )
        .bind(project_id.to_string())
        .bind(id.to_string())
        .execute(&mut *conn)
        .await?
        .rows_affected());
        if done == 0 {
            return Err(StoreError::NotFound("connected app"));
        }
        Ok(())
    }

    /// Deletes a grant anywhere in this tenant.
    pub async fn delete_tenant_grant(&self, id: Uuid) -> Result<OAuthGrant, StoreError> {
        let g = with_db!(self, |conn| {
            let g = grant_where!(conn, "g.id = $1", id.to_string());
            if g.is_some() {
                sqlx::query("DELETE FROM oauth_grants WHERE id = $1")
                    .bind(id.to_string())
                    .execute(&mut *conn)
                    .await?;
            }
            g
        });
        g.ok_or(StoreError::NotFound("connected app"))
    }
}
