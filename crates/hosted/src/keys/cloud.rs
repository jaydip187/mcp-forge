//! Key providers over REST: HashiCorp Vault Transit, Google Cloud KMS and
//! Azure Key Vault. Tokens come from the environment or the platform's
//! metadata service and never appear in errors.

use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::{KeyProvider, WRAP_AAD};
use crate::sealing::{decrypt, encrypt};
use crate::BoxFuture;

const TIMEOUT: Duration = Duration::from_secs(10);
/// A fetched token is used until this long before it expires.
const TOKEN_MARGIN: Duration = Duration::from_secs(60);

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .expect("http client")
}

fn std_b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn std_unb64(v: &Value, field: &str, who: &str) -> Result<Vec<u8>, String> {
    v.pointer(field)
        .and_then(Value::as_str)
        .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
        .ok_or_else(|| format!("{who} response has no {field}"))
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// `https`, or `http` to this machine (tests, sidecars).
fn check_scheme(u: &reqwest::Url, what: &str) -> Result<(), String> {
    let local = matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if u.scheme() == "https" || (u.scheme() == "http" && local) {
        Ok(())
    } else {
        Err(format!("{what} must be an https URL"))
    }
}

/// POSTs JSON; the body of an answer, or an error naming only the status.
async fn post(
    http: &reqwest::Client,
    who: &str,
    op: &str,
    url: &str,
    auth: (&str, &str),
    body: Value,
) -> Result<Value, String> {
    let resp = http
        .post(url)
        .header(auth.0, auth.1)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("{who} {op} failed: {}", e.without_url()))?;
    let status = resp.status();
    if !status.is_success() {
        // The body may echo the request; it isn't repeated here.
        return Err(format!("{who} {op} failed ({status})"));
    }
    resp.json()
        .await
        .map_err(|_| format!("{who} {op}: the answer isn't JSON"))
}

/// A bearer token: fixed, from an environment variable, or fetched from a
/// metadata service and cached until shortly before it expires.
struct Tokens {
    fixed: Option<Zeroizing<String>>,
    env: &'static str,
    cached: tokio::sync::Mutex<Option<(Zeroizing<String>, Instant)>>,
}

impl Tokens {
    fn new(env: &'static str) -> Self {
        Self {
            fixed: None,
            env,
            cached: tokio::sync::Mutex::new(None),
        }
    }

    /// The token; `fetch` asks the metadata service for (token, lifetime).
    async fn get<F, Fut>(&self, fetch: F) -> Result<Zeroizing<String>, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<(String, u64), String>>,
    {
        if let Some(t) = &self.fixed {
            return Ok(t.clone());
        }
        if let Some(t) = env(self.env) {
            return Ok(Zeroizing::new(t));
        }
        let mut c = self.cached.lock().await;
        if let Some((t, until)) = c.as_ref() {
            if Instant::now() < *until {
                return Ok(t.clone());
            }
        }
        let (t, secs) = fetch().await?;
        let t = Zeroizing::new(t);
        let life = Duration::from_secs(secs).saturating_sub(TOKEN_MARGIN);
        *c = Some((t.clone(), Instant::now() + life));
        Ok(t)
    }
}

async fn metadata_token(
    http: &reqwest::Client,
    who: &str,
    url: &str,
    header: (&str, &str),
) -> Result<(String, u64), String> {
    let resp = http
        .get(url)
        .header(header.0, header.1)
        .send()
        .await
        .map_err(|e| {
            format!(
                "{who}: no token from the metadata service: {}",
                e.without_url()
            )
        })?;
    if !resp.status().is_success() {
        return Err(format!(
            "{who}: no token from the metadata service ({})",
            resp.status()
        ));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|_| format!("{who}: the metadata token answer isn't JSON"))?;
    let token = v["access_token"]
        .as_str()
        .ok_or_else(|| format!("{who}: the metadata answer has no access_token"))?
        .to_owned();
    // Azure sends expires_in as a string, Google as a number.
    let secs = v["expires_in"]
        .as_u64()
        .or_else(|| v["expires_in"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(300);
    Ok((token, secs))
}

// ---------------------------------------------------------------- Vault

/// HashiCorp Vault's Transit engine:
/// `vault-transit:https://vault:8200/<mount>/<key>`. Token from
/// `VAULT_TOKEN`. The KEK id carries the key version, so a key rotated in
/// Vault shows up as a new KEK.
pub struct VaultTransit {
    addr: String,
    /// `<mount>/<key>`, e.g. `transit/tenants`.
    path: String,
    mount: String,
    key: String,
    tokens: Tokens,
    http: reqwest::Client,
}

impl std::fmt::Debug for VaultTransit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultTransit")
            .field("addr", &self.addr)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl VaultTransit {
    pub fn new(spec: &str) -> Result<Self, String> {
        const USAGE: &str = "MCP_FORGE_KMS must be vault-transit:https://<vault>/<mount>/<key>";
        let u = reqwest::Url::parse(spec).map_err(|_| USAGE.to_owned())?;
        check_scheme(&u, "the Vault address")?;
        let segs: Vec<&str> = u.path().split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() < 2 {
            return Err(USAGE.into());
        }
        let key = segs[segs.len() - 1].to_owned();
        let mount = segs[..segs.len() - 1].join("/");
        let mut base = u.clone();
        base.set_path("");
        Ok(Self {
            addr: base.as_str().trim_end_matches('/').to_owned(),
            path: format!("{mount}/{key}"),
            mount,
            key,
            tokens: Tokens::new("VAULT_TOKEN"),
            http: http(),
        })
    }

    pub fn with_token(mut self, token: &str) -> Self {
        self.tokens.fixed = Some(Zeroizing::new(token.to_owned()));
        self
    }

    async fn call(&self, op: &str, body: Value) -> Result<Value, String> {
        let token = self
            .tokens
            .get(|| async { Err("VAULT_TOKEN isn't set".to_owned()) })
            .await?;
        let url = format!("{}/v1/{}/{op}/{}", self.addr, self.mount, self.key);
        post(
            &self.http,
            "Vault",
            op,
            &url,
            ("x-vault-token", token.as_str()),
            body,
        )
        .await
    }
}

impl KeyProvider for VaultTransit {
    fn wrap<'a>(&'a self, dek: &'a [u8]) -> BoxFuture<'a, Result<(Vec<u8>, String), String>> {
        Box::pin(async move {
            let v = self
                .call("encrypt", json!({ "plaintext": std_b64(dek) }))
                .await?;
            let ct = v
                .pointer("/data/ciphertext")
                .and_then(Value::as_str)
                .ok_or("Vault response has no ciphertext")?;
            // vault:v<N>:<base64>
            let version = ct
                .strip_prefix("vault:v")
                .and_then(|r| r.split(':').next())
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()) && !n.is_empty())
                .ok_or("Vault ciphertext has no key version")?;
            Ok((
                ct.as_bytes().to_vec(),
                format!("vault-transit:{}:v{version}", self.path),
            ))
        })
    }

    fn unwrap<'a>(
        &'a self,
        wrapped: &'a [u8],
        kek_id: &'a str,
    ) -> BoxFuture<'a, Result<Zeroizing<Vec<u8>>, String>> {
        Box::pin(async move {
            let path = kek_id
                .strip_prefix("vault-transit:")
                .and_then(|r| r.rsplit_once(':'))
                .map(|(p, _)| p)
                .ok_or_else(|| format!("this data key was wrapped by {kek_id}, not Vault"))?;
            if path != self.path {
                return Err(format!(
                    "this data key was wrapped by Vault key {path}, but the server has {}",
                    self.path
                ));
            }
            let ct = std::str::from_utf8(wrapped).map_err(|_| "bad Vault ciphertext")?;
            let v = self.call("decrypt", json!({ "ciphertext": ct })).await?;
            Ok(Zeroizing::new(std_unb64(&v, "/data/plaintext", "Vault")?))
        })
    }
}

// ---------------------------------------------------------------- GCP

/// Google Cloud KMS: `gcp-kms:projects/…/locations/…/keyRings/…/cryptoKeys/…`.
/// Token from `GOOGLE_OAUTH_ACCESS_TOKEN` or the metadata server. The KEK
/// id carries the key version that encrypted.
pub struct GcpKms {
    key: String,
    endpoint: String,
    metadata: String,
    tokens: Tokens,
    http: reqwest::Client,
}

impl std::fmt::Debug for GcpKms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GcpKms")
            .field("key", &self.key)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl GcpKms {
    pub fn new(key: &str) -> Result<Self, String> {
        let p: Vec<&str> = key.split('/').collect();
        let ok = p.len() == 8
            && p[0] == "projects"
            && p[2] == "locations"
            && p[4] == "keyRings"
            && p[6] == "cryptoKeys"
            && p.iter().all(|s| !s.is_empty());
        if !ok {
            return Err("MCP_FORGE_KMS must be gcp-kms:projects/<p>/locations/<l>/keyRings/<r>/cryptoKeys/<k>".into());
        }
        Ok(Self {
            key: key.to_owned(),
            endpoint: env("MCP_FORGE_GCP_KMS_ENDPOINT")
                .unwrap_or_else(|| "https://cloudkms.googleapis.com".into()),
            metadata: env("MCP_FORGE_GCP_METADATA_ENDPOINT")
                .unwrap_or_else(|| "http://metadata.google.internal".into()),
            tokens: Tokens::new("GOOGLE_OAUTH_ACCESS_TOKEN"),
            http: http(),
        })
    }

    pub fn with_endpoint(mut self, endpoint: &str) -> Self {
        self.endpoint = endpoint.trim_end_matches('/').to_owned();
        self
    }

    pub fn with_metadata_endpoint(mut self, endpoint: &str) -> Self {
        self.metadata = endpoint.trim_end_matches('/').to_owned();
        self
    }

    pub fn with_token(mut self, token: &str) -> Self {
        self.tokens.fixed = Some(Zeroizing::new(token.to_owned()));
        self
    }

    async fn call(&self, op: &str, body: Value) -> Result<Value, String> {
        let url = format!(
            "{}/computeMetadata/v1/instance/service-accounts/default/token",
            self.metadata
        );
        let token = self
            .tokens
            .get(|| metadata_token(&self.http, "Cloud KMS", &url, ("metadata-flavor", "Google")))
            .await?;
        let bearer = Zeroizing::new(format!("Bearer {}", token.as_str()));
        let url = format!("{}/v1/{}:{op}", self.endpoint, self.key);
        post(
            &self.http,
            "Cloud KMS",
            op,
            &url,
            ("authorization", bearer.as_str()),
            body,
        )
        .await
    }
}

impl KeyProvider for GcpKms {
    fn wrap<'a>(&'a self, dek: &'a [u8]) -> BoxFuture<'a, Result<(Vec<u8>, String), String>> {
        Box::pin(async move {
            let v = self
                .call(
                    "encrypt",
                    json!({ "plaintext": std_b64(dek), "additionalAuthenticatedData": std_b64(WRAP_AAD) }),
                )
                .await?;
            let version = v["name"]
                .as_str()
                .and_then(|n| n.rsplit_once("/cryptoKeyVersions/"))
                .map(|(_, n)| n.to_owned())
                .ok_or("Cloud KMS response has no key version")?;
            Ok((
                std_unb64(&v, "/ciphertext", "Cloud KMS")?,
                format!("gcp-kms:{}:v{version}", self.key),
            ))
        })
    }

    fn unwrap<'a>(
        &'a self,
        wrapped: &'a [u8],
        kek_id: &'a str,
    ) -> BoxFuture<'a, Result<Zeroizing<Vec<u8>>, String>> {
        Box::pin(async move {
            let key = kek_id
                .strip_prefix("gcp-kms:")
                .and_then(|r| r.rsplit_once(':'))
                .map(|(k, _)| k)
                .ok_or_else(|| format!("this data key was wrapped by {kek_id}, not Cloud KMS"))?;
            if key != self.key {
                return Err(format!(
                    "this data key was wrapped by {key}, but the server has {}",
                    self.key
                ));
            }
            let v = self
                .call(
                    "decrypt",
                    json!({ "ciphertext": std_b64(wrapped), "additionalAuthenticatedData": std_b64(WRAP_AAD) }),
                )
                .await?;
            Ok(Zeroizing::new(std_unb64(&v, "/plaintext", "Cloud KMS")?))
        })
    }
}

// ---------------------------------------------------------------- Azure

const AZURE_API: &str = "api-version=7.4";

/// Azure Key Vault: `azure-kv:https://<vault>.vault.azure.net/keys/<name>`,
/// RSA-OAEP-256 wrap. Token from `AZURE_ACCESS_TOKEN` or the managed
/// identity endpoint. Key Vault takes no associated data, so it wraps a
/// fresh binding key and the data key is sealed under that with ours.
pub struct AzureKeyVault {
    /// `https://<vault>` with no trailing slash.
    vault: String,
    name: String,
    imds: String,
    tokens: Tokens,
    http: reqwest::Client,
}

impl std::fmt::Debug for AzureKeyVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AzureKeyVault")
            .field("vault", &self.vault)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl AzureKeyVault {
    pub fn new(key_url: &str) -> Result<Self, String> {
        const USAGE: &str =
            "MCP_FORGE_KMS must be azure-kv:https://<vault>.vault.azure.net/keys/<name>";
        let u = reqwest::Url::parse(key_url).map_err(|_| USAGE.to_owned())?;
        check_scheme(&u, "the Key Vault URL")?;
        let segs: Vec<&str> = u.path().split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() != 2 || segs[0] != "keys" {
            return Err(USAGE.into());
        }
        let mut base = u.clone();
        base.set_path("");
        Ok(Self {
            vault: base.as_str().trim_end_matches('/').to_owned(),
            name: segs[1].to_owned(),
            imds: env("MCP_FORGE_AZURE_IMDS_ENDPOINT")
                .unwrap_or_else(|| "http://169.254.169.254".into()),
            tokens: Tokens::new("AZURE_ACCESS_TOKEN"),
            http: http(),
        })
    }

    pub fn with_token(mut self, token: &str) -> Self {
        self.tokens.fixed = Some(Zeroizing::new(token.to_owned()));
        self
    }

    pub fn with_imds_endpoint(mut self, endpoint: &str) -> Self {
        self.imds = endpoint.trim_end_matches('/').to_owned();
        self
    }

    async fn call(&self, op: &str, url: &str, body: Value) -> Result<Value, String> {
        let token_url = format!(
            "{}/metadata/identity/oauth2/token?api-version=2018-02-01&resource=https://vault.azure.net",
            self.imds
        );
        let token = self
            .tokens
            .get(|| metadata_token(&self.http, "Key Vault", &token_url, ("metadata", "true")))
            .await?;
        let bearer = Zeroizing::new(format!("Bearer {}", token.as_str()));
        post(
            &self.http,
            "Key Vault",
            op,
            url,
            ("authorization", bearer.as_str()),
            body,
        )
        .await
    }
}

fn url_b64(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// Stored blob: 2-byte length of the wrapped binding key, the wrapped
/// binding key, then the data key sealed under the binding key.
impl KeyProvider for AzureKeyVault {
    fn wrap<'a>(&'a self, dek: &'a [u8]) -> BoxFuture<'a, Result<(Vec<u8>, String), String>> {
        Box::pin(async move {
            let binding = crate::random_key();
            let url = format!("{}/keys/{}/wrapkey?{AZURE_API}", self.vault, self.name);
            let v = self
                .call(
                    "wrapkey",
                    &url,
                    json!({ "alg": "RSA-OAEP-256", "value": url_b64(&binding[..]) }),
                )
                .await?;
            let kid = v["kid"]
                .as_str()
                .ok_or("Key Vault response has no kid")?
                .to_owned();
            if !kid.starts_with(&format!("{}/keys/{}/", self.vault, self.name)) {
                return Err("Key Vault answered with another key".into());
            }
            let wrapped_binding = v["value"]
                .as_str()
                .and_then(|s| {
                    base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .decode(s)
                        .ok()
                })
                .ok_or("Key Vault response has no value")?;
            let len = u16::try_from(wrapped_binding.len()).map_err(|_| "wrapped key too long")?;
            let mut blob = len.to_be_bytes().to_vec();
            blob.extend_from_slice(&wrapped_binding);
            blob.extend_from_slice(&encrypt(&binding[..], WRAP_AAD, dek));
            Ok((blob, format!("azure-kv:{kid}")))
        })
    }

    fn unwrap<'a>(
        &'a self,
        wrapped: &'a [u8],
        kek_id: &'a str,
    ) -> BoxFuture<'a, Result<Zeroizing<Vec<u8>>, String>> {
        Box::pin(async move {
            let kid = kek_id
                .strip_prefix("azure-kv:")
                .ok_or_else(|| format!("this data key was wrapped by {kek_id}, not Key Vault"))?;
            // Only this vault's key gets our token.
            if !kid.starts_with(&format!("{}/keys/{}/", self.vault, self.name)) {
                return Err(format!(
                    "this data key was wrapped by {kid}, but the server has {}/keys/{}",
                    self.vault, self.name
                ));
            }
            let (len, rest) = wrapped.split_at_checked(2).ok_or("bad wrapped key")?;
            let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
            let (wb, sealed) = rest.split_at_checked(len).ok_or("bad wrapped key")?;
            let url = format!("{kid}/unwrapkey?{AZURE_API}");
            let v = self
                .call(
                    "unwrapkey",
                    &url,
                    json!({ "alg": "RSA-OAEP-256", "value": url_b64(wb) }),
                )
                .await?;
            let binding = Zeroizing::new(
                v["value"]
                    .as_str()
                    .and_then(|s| {
                        base64::engine::general_purpose::URL_SAFE_NO_PAD
                            .decode(s)
                            .ok()
                    })
                    .ok_or("Key Vault response has no value")?,
            );
            if binding.len() != 32 {
                return Err("Key Vault returned a key of the wrong size".into());
            }
            decrypt(&binding, WRAP_AAD, sealed)
                .ok_or_else(|| "the data key couldn't be unwrapped".to_owned())
        })
    }
}
