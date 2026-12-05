//! MCP sessions kept in Redis, so a legacy (session-mode) client keeps
//! working when another node serves its next request: rmcp replays the
//! stored `initialize` there. Keys are per tenant and project, so a
//! session id only ever restores into the service it was made for.

use std::time::Duration;

use forge_core::TenantId;
use forge_hosted::redis::Redis;
use rmcp::transport::streamable_http_server::session::store::{
    SessionState, SessionStore, SessionStoreError,
};
use uuid::Uuid;

/// How long an idle session can be restored.
pub const SESSION_TTL: Duration = Duration::from_secs(24 * 3600);

pub struct RedisSessionStore {
    redis: Redis,
    prefix: String,
}

impl RedisSessionStore {
    pub fn new(redis: Redis, tenant: TenantId, project: Uuid) -> Self {
        Self {
            redis,
            prefix: format!("forge:sess:{}:{project}:", tenant.0),
        }
    }

    fn key(&self, id: &str) -> String {
        format!("{}{id}", self.prefix)
    }
}

fn boxed(e: impl std::fmt::Display) -> SessionStoreError {
    e.to_string().into()
}

#[async_trait::async_trait]
impl SessionStore for RedisSessionStore {
    async fn load(&self, id: &str) -> Result<Option<SessionState>, SessionStoreError> {
        // Redis away: the session is unknown here, so the client gets 404
        // and starts a new one (rmcp turns an error into a 500).
        let raw = match self.redis.get(&self.key(id)).await {
            Ok(raw) => raw,
            Err(e) => {
                self.redis.degraded("session load", &e);
                return Ok(None);
            }
        };
        raw.map(|s| serde_json::from_str(&s).map_err(boxed))
            .transpose()
    }

    async fn store(&self, id: &str, state: &SessionState) -> Result<(), SessionStoreError> {
        let body = serde_json::to_string(state).map_err(boxed)?;
        self.redis
            .set_ex(&self.key(id), &body, SESSION_TTL)
            .await
            .map_err(|e| {
                self.redis.degraded("session store", &e);
                boxed(e)
            })
    }

    async fn delete(&self, id: &str) -> Result<(), SessionStoreError> {
        self.redis.del(&self.key(id)).await.map_err(|e| {
            self.redis.degraded("session delete", &e);
            boxed(e)
        })
    }
}
