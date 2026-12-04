//! AES-256-GCM with the context bound in: a ciphertext opens only for the
//! tenant, secret and version it was sealed for.

use forge_core::TenantId;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use uuid::Uuid;
use zeroize::Zeroizing;

/// `nonce || ciphertext+tag` of `plain` under `key`, bound to `aad`.
pub(crate) fn encrypt(key: &[u8], aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let k = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("32-byte key"));
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .expect("system randomness");
    let mut buf = plain.to_vec();
    k.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(aad),
        &mut buf,
    )
    .expect("sealing");
    let mut out = nonce.to_vec();
    out.extend_from_slice(&buf);
    buf.iter_mut().for_each(|b| *b = 0);
    out
}

/// The inverse of [`encrypt`]; `None` if the key, context or bytes differ.
pub(crate) fn decrypt(key: &[u8], aad: &[u8], sealed: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if key.len() != 32 || sealed.len() < NONCE_LEN + AES_256_GCM.tag_len() {
        return None;
    }
    let k = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    let (nonce, ct) = sealed.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut buf = Zeroizing::new(ct.to_vec());
    let len = k.open_in_place(nonce, Aad::from(aad), &mut buf).ok()?.len();
    buf.truncate(len);
    Some(buf)
}

fn aad(tenant: TenantId, secret_id: Uuid, version: i32) -> Vec<u8> {
    let mut a = Vec::with_capacity(36);
    a.extend_from_slice(tenant.0.as_bytes());
    a.extend_from_slice(secret_id.as_bytes());
    a.extend_from_slice(&version.to_be_bytes());
    a
}

/// Seals a secret value with the tenant's data key.
pub fn seal(dek: &[u8], tenant: TenantId, secret_id: Uuid, version: i32, value: &str) -> Vec<u8> {
    encrypt(dek, &aad(tenant, secret_id, version), value.as_bytes())
}

/// Opens a sealed secret value. Errors never include the value.
pub fn open(
    dek: &[u8],
    tenant: TenantId,
    secret_id: Uuid,
    version: i32,
    sealed: &[u8],
) -> Result<Zeroizing<String>, String> {
    let plain = decrypt(dek, &aad(tenant, secret_id, version), sealed)
        .ok_or_else(|| "the secret couldn't be decrypted".to_owned())?;
    let s =
        std::str::from_utf8(&plain).map_err(|_| "the secret couldn't be decrypted".to_owned())?;
    Ok(Zeroizing::new(s.to_owned()))
}
