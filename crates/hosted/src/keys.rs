//! Key-encryption keys: they wrap each tenant's data key. The KEK itself
//! never reaches the database.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use ring::digest::{digest, SHA256};
use zeroize::Zeroizing;

use crate::sealing::{decrypt, encrypt};
use crate::sigv4::{sign_post, Credentials, PostRequest};
use crate::BoxFuture;

mod cloud;
pub use cloud::{AzureKeyVault, GcpKms, VaultTransit};

/// Wraps and unwraps data keys.
pub trait KeyProvider: Send + Sync {
    /// The wrapped key and the id of the KEK that wrapped it.
    fn wrap<'a>(&'a self, dek: &'a [u8]) -> BoxFuture<'a, Result<(Vec<u8>, String), String>>;
    fn unwrap<'a>(
        &'a self,
        wrapped: &'a [u8],
        kek_id: &'a str,
    ) -> BoxFuture<'a, Result<Zeroizing<Vec<u8>>, String>>;
}

/// Bound into every wrapped data key, so a wrapped key can't be passed off
/// as some other sealed value.
pub(crate) const WRAP_AAD: &[u8] = b"mcp-forge data key v1";

/// A 32-byte KEK read from a local file (64 hex characters). For single
/// node deployments and tests; production should use a KMS.
pub struct LocalKek {
    key: Zeroizing<Vec<u8>>,
    id: String,
}

impl std::fmt::Debug for LocalKek {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalKek")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl LocalKek {
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = Zeroizing::new(
            std::fs::read_to_string(path)
                .map_err(|e| format!("can't read the key file {}: {e}", path.display()))?,
        );
        let key = Zeroizing::new(
            hex::decode(text.trim())
                .ok()
                .filter(|k| k.len() == 32)
                .ok_or_else(|| {
                    format!(
                        "the key file {} must hold 64 hex characters (32 bytes)",
                        path.display()
                    )
                })?,
        );
        let id = format!("local:{}", &hex::encode(digest(&SHA256, &key))[..8]);
        Ok(Self { key, id })
    }
}

impl KeyProvider for LocalKek {
    fn wrap<'a>(&'a self, dek: &'a [u8]) -> BoxFuture<'a, Result<(Vec<u8>, String), String>> {
        Box::pin(async move { Ok((encrypt(&self.key, WRAP_AAD, dek), self.id.clone())) })
    }

    fn unwrap<'a>(
        &'a self,
        wrapped: &'a [u8],
        kek_id: &'a str,
    ) -> BoxFuture<'a, Result<Zeroizing<Vec<u8>>, String>> {
        Box::pin(async move {
            if kek_id != self.id {
                return Err(format!(
                    "this data key was wrapped by {kek_id}, but the server has {}",
                    self.id
                ));
            }
            decrypt(&self.key, WRAP_AAD, wrapped)
                .ok_or_else(|| "the data key couldn't be unwrapped".to_owned())
        })
    }
}

/// AWS KMS, called over HTTPS with SigV4. Credentials come from
/// `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and `AWS_SESSION_TOKEN`.
pub struct AwsKms {
    key_id: String,
    region: String,
    endpoint: String,
    creds: Option<Credentials>,
    http: reqwest::Client,
}

impl std::fmt::Debug for AwsKms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsKms")
            .field("key_id", &self.key_id)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl AwsKms {
    /// `key_arn` is `arn:aws:kms:<region>:<account>:key/<id>` (or `alias/…`).
    pub fn new(key_arn: &str) -> Result<Self, String> {
        let parts: Vec<&str> = key_arn.splitn(6, ':').collect();
        let ok = parts.len() == 6
            && parts[0] == "arn"
            && parts[2] == "kms"
            && !parts[3].is_empty()
            && (parts[5].starts_with("key/") || parts[5].starts_with("alias/"));
        if !ok {
            return Err(
                "MCP_FORGE_KMS must be aws-kms:arn:aws:kms:<region>:<account>:key/<id>".into(),
            );
        }
        let region = parts[3].to_owned();
        Ok(Self {
            key_id: key_arn.to_owned(),
            endpoint: format!("https://kms.{region}.amazonaws.com"),
            region,
            creds: None,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("http client"),
        })
    }

    /// Sends requests elsewhere (tests, VPC endpoints).
    pub fn with_endpoint(mut self, endpoint: &str) -> Self {
        self.endpoint = endpoint.trim_end_matches('/').to_owned();
        self
    }

    /// Fixed credentials instead of the environment's.
    pub fn with_credentials(
        mut self,
        access_key: &str,
        secret_key: &str,
        token: Option<&str>,
    ) -> Self {
        self.creds = Some(Credentials {
            access_key: access_key.to_owned(),
            secret_key: secret_key.to_owned(),
            session_token: token.map(str::to_owned),
        });
        self
    }

    fn credentials(&self) -> Result<Credentials, String> {
        if let Some(c) = &self.creds {
            return Ok(Credentials {
                access_key: c.access_key.clone(),
                secret_key: c.secret_key.clone(),
                session_token: c.session_token.clone(),
            });
        }
        let var = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
        match (var("AWS_ACCESS_KEY_ID"), var("AWS_SECRET_ACCESS_KEY")) {
            (Some(a), Some(s)) => Ok(Credentials {
                access_key: a,
                secret_key: s,
                session_token: var("AWS_SESSION_TOKEN"),
            }),
            _ => {
                Err("AWS credentials aren't set (AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY)".into())
            }
        }
    }

    async fn call(&self, op: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
        let body = serde_json::to_vec(&body).expect("json");
        let url = reqwest::Url::parse(&format!("{}/", self.endpoint))
            .map_err(|e| format!("bad KMS endpoint: {e}"))?;
        let host = match (url.host_str(), url.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_owned(),
            _ => return Err("bad KMS endpoint".into()),
        };
        let date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let ct = "application/x-amz-json-1.1";
        let target = format!("TrentService.{op}");
        let creds = self.credentials()?;
        let mut req = self
            .http
            .post(url)
            .header("content-type", ct)
            .body(body.clone());
        let signed = sign_post(
            &creds,
            &PostRequest {
                region: &self.region,
                service: "kms",
                host: &host,
                target: &target,
                content_type: ct,
                body: &body,
                amz_date: &date,
            },
        );
        for (k, v) in signed {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("KMS {op} failed: {}", e.without_url()))?;
        let status = resp.status();
        let v: serde_json::Value = resp.json().await.unwrap_or_default();
        if !status.is_success() {
            // AWS error bodies carry a type and message, never key material.
            let kind = v.get("__type").and_then(|t| t.as_str()).unwrap_or("error");
            return Err(format!("KMS {op} failed ({status}): {kind}"));
        }
        Ok(v)
    }
}

fn b64(v: &serde_json::Value, field: &str) -> Result<Vec<u8>, String> {
    v.get(field)
        .and_then(|s| s.as_str())
        .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
        .ok_or_else(|| format!("KMS response has no {field}"))
}

impl KeyProvider for AwsKms {
    fn wrap<'a>(&'a self, dek: &'a [u8]) -> BoxFuture<'a, Result<(Vec<u8>, String), String>> {
        Box::pin(async move {
            let v = self
                .call(
                    "Encrypt",
                    serde_json::json!({
                        "KeyId": self.key_id,
                        "Plaintext": base64::engine::general_purpose::STANDARD.encode(dek),
                    }),
                )
                .await?;
            Ok((
                b64(&v, "CiphertextBlob")?,
                format!("aws-kms:{}", self.key_id),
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
                .strip_prefix("aws-kms:")
                .ok_or_else(|| format!("this data key was wrapped by {kek_id}, not AWS KMS"))?;
            let v = self
                .call(
                    "Decrypt",
                    serde_json::json!({
                        "KeyId": key,
                        "CiphertextBlob": base64::engine::general_purpose::STANDARD.encode(wrapped),
                    }),
                )
                .await?;
            Ok(Zeroizing::new(b64(&v, "Plaintext")?))
        })
    }
}

/// Wraps with the current KEK; unwraps with whichever of the current and
/// previous KEKs wrapped the key (`MCP_FORGE_KMS_PREVIOUS`), so keys can be
/// rewrapped after a KEK change.
pub struct WithPrevious {
    pub current: Arc<dyn KeyProvider>,
    pub previous: Vec<Arc<dyn KeyProvider>>,
}

impl KeyProvider for WithPrevious {
    fn wrap<'a>(&'a self, dek: &'a [u8]) -> BoxFuture<'a, Result<(Vec<u8>, String), String>> {
        self.current.wrap(dek)
    }

    fn unwrap<'a>(
        &'a self,
        wrapped: &'a [u8],
        kek_id: &'a str,
    ) -> BoxFuture<'a, Result<Zeroizing<Vec<u8>>, String>> {
        Box::pin(async move {
            let first = match self.current.unwrap(wrapped, kek_id).await {
                Ok(k) => return Ok(k),
                Err(e) => e,
            };
            for p in &self.previous {
                if let Ok(k) = p.unwrap(wrapped, kek_id).await {
                    return Ok(k);
                }
            }
            Err(first)
        })
    }
}

/// Counts calls to the provider it wraps (`forge_kms_calls_total`).
pub struct Metered(pub Arc<dyn KeyProvider>);

fn count<T, E>(op: &str, r: &Result<T, E>) {
    let result = if r.is_ok() { "ok" } else { "error" };
    forge_core::metrics::KMS_CALLS.inc(&[op, result]);
}

impl KeyProvider for Metered {
    fn wrap<'a>(&'a self, dek: &'a [u8]) -> BoxFuture<'a, Result<(Vec<u8>, String), String>> {
        Box::pin(async move {
            let r = self.0.wrap(dek).await;
            count("wrap", &r);
            r
        })
    }

    fn unwrap<'a>(
        &'a self,
        wrapped: &'a [u8],
        kek_id: &'a str,
    ) -> BoxFuture<'a, Result<Zeroizing<Vec<u8>>, String>> {
        Box::pin(async move {
            let r = self.0.unwrap(wrapped, kek_id).await;
            count("unwrap", &r);
            r
        })
    }
}

/// The provider `MCP_FORGE_KMS` names: `local:/path/to/key`,
/// `aws-kms:<key arn>`, `vault-transit:<addr>/<mount>/<key>`,
/// `gcp-kms:projects/…/cryptoKeys/<key>` or
/// `azure-kv:https://<vault>.vault.azure.net/keys/<name>`.
pub fn key_provider_from_env(spec: &str) -> Result<Arc<dyn KeyProvider>, String> {
    if let Some(path) = spec.strip_prefix("local:") {
        Ok(Arc::new(LocalKek::from_file(Path::new(path))?))
    } else if let Some(arn) = spec.strip_prefix("aws-kms:") {
        Ok(Arc::new(AwsKms::new(arn)?))
    } else if let Some(v) = spec.strip_prefix("vault-transit:") {
        Ok(Arc::new(VaultTransit::new(v)?))
    } else if let Some(k) = spec.strip_prefix("gcp-kms:") {
        Ok(Arc::new(GcpKms::new(k)?))
    } else if let Some(k) = spec.strip_prefix("azure-kv:") {
        Ok(Arc::new(AzureKeyVault::new(k)?))
    } else {
        Err(
            "MCP_FORGE_KMS must start with local:, aws-kms:, vault-transit:, gcp-kms: or azure-kv:"
                .into(),
        )
    }
}
