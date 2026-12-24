//! Key rotation: rewrapping tenant data keys under the current KEK, and
//! replacing a tenant's data key with every secret resealed.

use forge_core::TenantId;
use forge_store::{OperatorStore, StoreError};

use crate::dek::DekCache;
use crate::sealing::{open, seal};

/// Rewraps every tenant key (current and previous), identity signing key,
/// and webhook and user check signing secret not wrapped by the current KEK:
/// (rewrapped, failed).
pub async fn rewrap_keys(store: &OperatorStore, deks: &DekCache) -> Result<(usize, usize), String> {
    let provider = deks.provider();
    // The current KEK's id, from wrapping a throwaway key.
    let (_, current) = provider.wrap(&crate::random_key()[..]).await?;
    let tenants = store.tenant_keys().await.map_err(|e| e.to_string())?;
    let (mut done, mut failed) = (0, 0);
    for t in tenants {
        let stale = t.current.1 != current || t.previous.as_ref().is_some_and(|p| p.1 != current);
        if !stale {
            continue;
        }
        let result = async {
            let cur = rewrap(provider.as_ref(), &current, t.current.clone()).await?;
            let prev = match t.previous.clone() {
                Some(p) => Some(rewrap(provider.as_ref(), &current, p).await?),
                None => None,
            };
            store
                .set_wrapped_keys(t.tenant, &t.current.0, &cur, prev.as_ref())
                .await
                .map_err(|e| e.to_string())
        }
        .await;
        match result {
            Ok(true) => {
                deks.forget(t.tenant);
                done += 1;
            }
            // Changed meanwhile (rotated): the next round looks again.
            Ok(false) => {}
            Err(e) => {
                tracing::error!(tenant = %t.tenant.0, error = %e, "could not rewrap a workspace key");
                failed += 1;
            }
        }
    }
    for k in store
        .signing_keys_wrapped()
        .await
        .map_err(|e| e.to_string())?
    {
        if k.private_key_kek == current {
            continue;
        }
        let result = async {
            let (w, kek) = rewrap(
                provider.as_ref(),
                &current,
                (k.private_key.clone(), k.private_key_kek.clone()),
            )
            .await?;
            store
                .set_signing_key_wrapped(&k.kid, &k.private_key, &w, &kek)
                .await
                .map_err(|e| e.to_string())
        }
        .await;
        match result {
            Ok(true) => done += 1,
            Ok(false) => {}
            Err(e) => {
                tracing::error!(kid = %k.kid, error = %e, "could not rewrap a signing key");
                failed += 1;
            }
        }
    }
    for (id, wrapped, kek) in store.webhook_secrets().await.map_err(|e| e.to_string())? {
        if kek == current {
            continue;
        }
        let result = async {
            let (w, k) = rewrap(provider.as_ref(), &current, (wrapped.clone(), kek)).await?;
            store
                .set_webhook_secret(&id, &wrapped, &w, &k)
                .await
                .map_err(|e| e.to_string())
        }
        .await;
        match result {
            Ok(true) => done += 1,
            Ok(false) => {}
            Err(e) => {
                tracing::error!(webhook = %id, error = %e, "could not rewrap a webhook secret");
                failed += 1;
            }
        }
    }
    for (id, wrapped, kek) in store
        .user_check_secrets()
        .await
        .map_err(|e| e.to_string())?
    {
        if kek == current {
            continue;
        }
        let result = async {
            let (w, k) = rewrap(provider.as_ref(), &current, (wrapped.clone(), kek)).await?;
            store
                .set_user_check_secret(&id, &wrapped, &w, &k)
                .await
                .map_err(|e| e.to_string())
        }
        .await;
        match result {
            Ok(true) => done += 1,
            Ok(false) => {}
            Err(e) => {
                tracing::error!(project = %id, error = %e, "could not rewrap a user check secret");
                failed += 1;
            }
        }
    }
    Ok((done, failed))
}

/// `w` wrapped by the KEK with id `current` (unchanged when it already is).
async fn rewrap(
    provider: &dyn crate::keys::KeyProvider,
    current: &str,
    w: (Vec<u8>, String),
) -> Result<(Vec<u8>, String), String> {
    if w.1 == current {
        return Ok(w);
    }
    let plain = provider.unwrap(&w.0, &w.1).await?;
    provider.wrap(&plain).await
}

/// Gives the tenant a new data key, resealing every secret version under
/// it; the old key is kept as the previous one. The number of secret
/// versions resealed.
pub async fn rotate_data_key(
    store: &OperatorStore,
    deks: &DekCache,
    tenant: TenantId,
) -> Result<usize, RotateError> {
    // Fresh from the database, not a cached key another node replaced.
    deks.forget(tenant);
    let (was, _) = store.tenant_data_key(tenant).await?;
    let cur = deks.get(tenant).await.map_err(RotateError::Key)?;
    let prev = deks.previous(tenant).await.map_err(RotateError::Key)?;
    let rows = store.sealed_rows(tenant).await?;
    let new = crate::random_key();
    let mut resealed = Vec::with_capacity(rows.len());
    for r in &rows {
        let plain = open(&cur[..], tenant, r.id, r.version, &r.ciphertext)
            .or_else(|e| match &prev {
                Some(p) => open(&p[..], tenant, r.id, r.version, &r.ciphertext),
                None => Err(e),
            })
            .map_err(|_| {
                RotateError::Key(format!(
                    "secret {} version {} opens with neither key; not rotating",
                    r.name, r.version
                ))
            })?;
        resealed.push((
            r.id,
            r.ciphertext.clone(),
            seal(&new[..], tenant, r.id, r.version, plain.as_str()),
        ));
    }
    let wrapped = deks
        .provider()
        .wrap(&new[..])
        .await
        .map_err(RotateError::Key)?;
    store
        .rotate_data_key(tenant, &was, &wrapped, &resealed)
        .await?;
    deks.forget(tenant);
    Ok(resealed.len())
}

#[derive(Debug)]
pub enum RotateError {
    Store(StoreError),
    /// A key couldn't be unwrapped or a secret opened.
    Key(String),
}

impl From<StoreError> for RotateError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}
