//! Signs identity assertions (ES256 JWTs) with operator signing keys kept in
//! Postgres, wrapped by the KEK provider, and publishes their public halves
//! as a JWKS.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use chrono::Utc;
use forge_core::{AssertionClaims, IdentityFuture, IdentitySigner};
use forge_store::{OperatorStore, SigningKeyRow};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::keys::KeyProvider;

/// How long a node signs with the key it loaded before looking again (a
/// rotation on another node reaches it within this).
const ACTIVE_TTL: Duration = Duration::from_secs(300);
/// How long a retired key stays published.
pub const RETIRED_PUBLISHED_DAYS: i64 = 7;
/// Assertion lifetimes allowed.
pub const MIN_TTL_SECS: u32 = 30;
pub const MAX_TTL_SECS: u32 = 300;

struct Active {
    kid: String,
    pair: EcdsaKeyPair,
}

pub struct Signer {
    store: OperatorStore,
    provider: Arc<dyn KeyProvider>,
    issuer: String,
    rng: SystemRandom,
    active: Mutex<Option<(Instant, Arc<Active>)>>,
}

impl std::fmt::Debug for Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Signer")
            .field("issuer", &self.issuer)
            .finish_non_exhaustive()
    }
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random_hex(n: usize) -> String {
    hex::encode(&crate::random_key()[..n])
}

/// The public JWK of a P-256 key (uncompressed point `04 || x || y`).
fn public_jwk(kid: &str, point: &[u8]) -> Value {
    json!({
        "kty": "EC", "crv": "P-256", "use": "sig", "alg": "ES256", "kid": kid,
        "x": b64(&point[1..33]), "y": b64(&point[33..65]),
    })
}

impl Signer {
    /// `issuer`: the `iss` of every assertion, e.g. `https://mcp.example.com`.
    pub fn new(store: OperatorStore, provider: Arc<dyn KeyProvider>, issuer: String) -> Self {
        Self {
            store,
            provider,
            issuer,
            rng: SystemRandom::new(),
            active: Mutex::new(None),
        }
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// Makes a key and stores it (retiring the active one with `retire`).
    /// Returns its kid, or `None` when another node made the first key.
    async fn create(&self, retire: bool) -> Result<Option<String>, String> {
        let pkcs8 = Zeroizing::new(
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &self.rng)
                .map_err(|_| "could not generate a signing key".to_owned())?
                .as_ref()
                .to_vec(),
        );
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &self.rng)
            .map_err(|_| "could not load the new signing key".to_owned())?;
        let kid = random_hex(8);
        let jwk = public_jwk(&kid, pair.public_key().as_ref());
        let (wrapped, kek) = self.provider.wrap(&pkcs8).await?;
        let row = SigningKeyRow {
            kid: kid.clone(),
            private_key: wrapped,
            private_key_kek: kek,
        };
        let added = self
            .store
            .add_signing_key(&row, &jwk, retire, Utc::now())
            .await
            .map_err(|e| format!("could not store the signing key: {e}"))?;
        *self.active.lock().expect("signer lock") = None;
        Ok(added.then_some(kid))
    }

    /// Retires the active key and starts signing with a new one; the old
    /// key stays published for [`RETIRED_PUBLISHED_DAYS`].
    pub async fn rotate(&self) -> Result<String, String> {
        self.create(true)
            .await?
            .ok_or_else(|| "the signing key wasn't rotated".to_owned())
    }

    async fn active(&self) -> Result<Arc<Active>, String> {
        if let Some((at, a)) = self.active.lock().expect("signer lock").as_ref() {
            if at.elapsed() < ACTIVE_TTL {
                return Ok(a.clone());
            }
        }
        let row = match self.load().await? {
            Some(r) => r,
            None => {
                self.create(false).await?;
                self.load()
                    .await?
                    .ok_or_else(|| "no signing key could be made".to_owned())?
            }
        };
        let pkcs8 = self
            .provider
            .unwrap(&row.private_key, &row.private_key_kek)
            .await?;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &self.rng)
            .map_err(|_| "the stored signing key couldn't be loaded".to_owned())?;
        let a = Arc::new(Active { kid: row.kid, pair });
        *self.active.lock().expect("signer lock") = Some((Instant::now(), a.clone()));
        Ok(a)
    }

    async fn load(&self) -> Result<Option<SigningKeyRow>, String> {
        self.store
            .active_signing_key()
            .await
            .map_err(|e| format!("could not read the signing key: {e}"))
    }

    /// The JWKS: the active key (made if there is none yet) and keys
    /// retired in the last [`RETIRED_PUBLISHED_DAYS`].
    pub async fn jwks(&self) -> Result<Value, String> {
        self.active().await?;
        let keys = self
            .store
            .published_signing_keys(Utc::now() - chrono::Duration::days(RETIRED_PUBLISHED_DAYS))
            .await
            .map_err(|e| format!("could not read the signing keys: {e}"))?;
        Ok(json!({ "keys": keys }))
    }

    /// A real assertion for `c`, marked with the claim `sample: true`, for
    /// admins checking their upstream's verification: the token, its JOSE
    /// header and its claims.
    pub async fn sample(&self, c: &AssertionClaims) -> Result<(String, Value, Value), String> {
        self.sign_marked(c, true).await
    }

    async fn sign(&self, c: &AssertionClaims) -> Result<String, String> {
        Ok(self.sign_marked(c, false).await?.0)
    }

    async fn sign_marked(
        &self,
        c: &AssertionClaims,
        sample: bool,
    ) -> Result<(String, Value, Value), String> {
        let a = self.active().await?;
        let now = Utc::now().timestamp();
        let ttl = c.ttl_secs.clamp(MIN_TTL_SECS, MAX_TTL_SECS);
        let header = json!({ "alg": "ES256", "typ": "JWT", "kid": a.kid });
        let mut claims = json!({
            "iss": self.issuer, "aud": c.audience, "sub": c.subject,
            "tenant": c.tenant, "tenant_id": c.tenant_id, "project": c.project, "tool": c.tool,
            "iat": now, "exp": now + i64::from(ttl), "jti": random_hex(16),
        });
        if let Some(e) = &c.email {
            claims["email"] = json!(e);
        }
        if let Some(l) = &c.login {
            claims["login"] = json!(l);
        }
        if sample {
            claims["sample"] = json!(true);
        }
        let input = format!(
            "{}.{}",
            b64(header.to_string().as_bytes()),
            b64(claims.to_string().as_bytes())
        );
        let sig = a
            .pair
            .sign(&self.rng, input.as_bytes())
            .map_err(|_| "could not sign the identity assertion".to_owned())?;
        Ok((format!("{input}.{}", b64(sig.as_ref())), header, claims))
    }
}

impl IdentitySigner for Signer {
    fn assertion<'a>(&'a self, claims: &'a AssertionClaims) -> IdentityFuture<'a> {
        Box::pin(self.sign(claims))
    }
}
