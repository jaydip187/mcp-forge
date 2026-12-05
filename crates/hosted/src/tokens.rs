//! Upstream OAuth tokens per person (hosted mode), sealed with the
//! tenant's data key.

use std::sync::Arc;

use forge_core::TenantId;
use forge_store::{OAuthToken, SealedToken, StoreError, TenantStore, TokenVault, VaultFuture};
use uuid::Uuid;

use crate::dek::DekCache;
use crate::sealing::{open, seal};

/// AAD versions: an access token can't be swapped for a refresh token.
const ACCESS: i32 = 1;
const REFRESH: i32 = 2;

pub struct PersonTokens {
    deks: Arc<DekCache>,
}

impl std::fmt::Debug for PersonTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersonTokens").finish_non_exhaustive()
    }
}

/// One id binding a sealed value to both the auth config and the person.
fn binding(auth: Uuid, person: Uuid) -> Uuid {
    let (a, p) = (auth.as_bytes(), person.as_bytes());
    let mut b = [0u8; 16];
    for i in 0..16 {
        b[i] = a[i] ^ p[(i + 7) % 16];
    }
    Uuid::from_bytes(b)
}

fn key_error(e: String) -> StoreError {
    StoreError::Corrupt(format!("upstream OAuth token: {e}"))
}

impl PersonTokens {
    pub fn new(deks: Arc<DekCache>) -> Self {
        Self { deks }
    }

    /// Opens with the current key, re-read if it fails, then the previous
    /// one (a rotation since the token was stored).
    async fn open_any(
        &self,
        tenant: TenantId,
        id: Uuid,
        version: i32,
        sealed: &[u8],
    ) -> Result<Option<String>, StoreError> {
        let dek = self.deks.get(tenant).await.map_err(key_error)?;
        if let Ok(v) = open(&dek[..], tenant, id, version, sealed) {
            return Ok(Some(v.as_str().to_owned()));
        }
        self.deks.forget(tenant);
        let dek = self.deks.get(tenant).await.map_err(key_error)?;
        if let Ok(v) = open(&dek[..], tenant, id, version, sealed) {
            return Ok(Some(v.as_str().to_owned()));
        }
        if let Some(prev) = self.deks.previous(tenant).await.map_err(key_error)? {
            if let Ok(v) = open(&prev[..], tenant, id, version, sealed) {
                return Ok(Some(v.as_str().to_owned()));
            }
        }
        Ok(None)
    }

    async fn get_inner(
        &self,
        store: &TenantStore,
        auth: Uuid,
        person: Option<Uuid>,
    ) -> Result<Option<OAuthToken>, StoreError> {
        let Some(person) = person else {
            return Ok(None);
        };
        let Some(row) = store.person_token(auth, person).await? else {
            return Ok(None);
        };
        let (tenant, id) = (store.tenant(), binding(auth, person));
        // A token sealed under keys since replaced: the person reconnects.
        let Some(access) = self.open_any(tenant, id, ACCESS, &row.access).await? else {
            tracing::warn!(auth = %auth, "an upstream OAuth token couldn't be opened; it must be connected again");
            return Ok(None);
        };
        let refresh = match &row.refresh {
            Some(r) => self.open_any(tenant, id, REFRESH, r).await?,
            None => None,
        };
        Ok(Some(OAuthToken {
            access_token: access,
            refresh_token: refresh,
            expires_at: row.expires_at,
            scope: row.scope,
            connected_at: row.connected_at,
            connected_by: row.connected_by,
        }))
    }

    async fn put_inner(
        &self,
        store: &TenantStore,
        auth: Uuid,
        person: Option<Uuid>,
        t: &OAuthToken,
    ) -> Result<(), StoreError> {
        let person = person.ok_or_else(|| {
            StoreError::Corrupt("an upstream OAuth token needs a person in hosted mode".into())
        })?;
        let tenant = store.tenant();
        // Always the current key (see SealedSecretResolver::put).
        self.deks.forget(tenant);
        let dek = self.deks.get(tenant).await.map_err(key_error)?;
        let id = binding(auth, person);
        let sealed = SealedToken {
            access: seal(&dek[..], tenant, id, ACCESS, &t.access_token),
            refresh: t
                .refresh_token
                .as_deref()
                .map(|r| seal(&dek[..], tenant, id, REFRESH, r)),
            expires_at: t.expires_at,
            scope: t.scope.clone(),
            connected_at: t.connected_at,
            connected_by: t.connected_by.clone(),
        };
        store.put_person_token(auth, person, &sealed).await
    }
}

impl TokenVault for PersonTokens {
    fn per_person(&self) -> bool {
        true
    }
    fn get<'a>(
        &'a self,
        store: &'a TenantStore,
        auth: Uuid,
        person: Option<Uuid>,
    ) -> VaultFuture<'a, Option<OAuthToken>> {
        Box::pin(self.get_inner(store, auth, person))
    }
    fn put<'a>(
        &'a self,
        store: &'a TenantStore,
        auth: Uuid,
        person: Option<Uuid>,
        token: &'a OAuthToken,
    ) -> VaultFuture<'a, ()> {
        Box::pin(self.put_inner(store, auth, person, token))
    }
    fn delete<'a>(
        &'a self,
        store: &'a TenantStore,
        auth: Uuid,
        person: Option<Uuid>,
    ) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            match person {
                Some(p) => store.delete_person_token(auth, p).await,
                None => Ok(()),
            }
        })
    }
}
