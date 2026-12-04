//! Unwrapped tenant data keys, cached briefly so each secret lookup doesn't
//! call the KMS.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use forge_core::TenantId;
use forge_store::OperatorStore;
use zeroize::Zeroizing;

use crate::keys::KeyProvider;

/// How long an unwrapped data key stays in memory.
pub const DEK_TTL: Duration = Duration::from_secs(600);

type Entry = (Instant, Arc<Zeroizing<[u8; 32]>>);

pub struct DekCache {
    provider: Arc<dyn KeyProvider>,
    store: OperatorStore,
    ttl: Duration,
    keys: Mutex<HashMap<TenantId, Entry>>,
}

impl std::fmt::Debug for DekCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DekCache")
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

impl DekCache {
    pub fn new(provider: Arc<dyn KeyProvider>, store: OperatorStore, ttl: Duration) -> Self {
        Self {
            provider,
            store,
            ttl,
            keys: Mutex::new(HashMap::new()),
        }
    }

    pub fn provider(&self) -> &Arc<dyn KeyProvider> {
        &self.provider
    }

    /// A new data key for a tenant being created: (wrapped key, KEK id).
    pub async fn new_wrapped_key(&self) -> Result<(Vec<u8>, String), String> {
        let k = crate::random_key();
        self.provider.wrap(&k[..]).await
    }

    /// The tenant's data key, unwrapping it if it isn't cached.
    pub async fn get(&self, tenant: TenantId) -> Result<Arc<Zeroizing<[u8; 32]>>, String> {
        let now = Instant::now();
        {
            let mut keys = self.keys.lock().expect("dek cache lock");
            keys.retain(|_, (at, _)| now.duration_since(*at) < self.ttl);
            if let Some((_, k)) = keys.get(&tenant) {
                return Ok(k.clone());
            }
        }
        let (wrapped, kek_id) = self
            .store
            .tenant_data_key(tenant)
            .await
            .map_err(|e| format!("the workspace's key couldn't be read: {e}"))?;
        let plain = self.provider.unwrap(&wrapped, &kek_id).await?;
        let mut key = Zeroizing::new([0u8; 32]);
        if plain.len() != 32 {
            return Err("the workspace's key has the wrong length".into());
        }
        key.copy_from_slice(&plain);
        let key = Arc::new(key);
        self.keys
            .lock()
            .expect("dek cache lock")
            .insert(tenant, (now, key.clone()));
        Ok(key)
    }

    /// Forgets a tenant's key (on purge or KEK rotation).
    pub fn forget(&self, tenant: TenantId) {
        self.keys.lock().expect("dek cache lock").remove(&tenant);
    }
}
