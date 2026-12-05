//! Vault Transit, Google Cloud KMS and Azure Key Vault against mocks of
//! their APIs. Each mock "encrypts" by base64 round-tripping and refuses
//! requests without the right token.

use base64::Engine as _;
use forge_hosted::keys::{key_provider_from_env, AzureKeyVault, GcpKms, KeyProvider, VaultTransit};
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const TOKEN: &str = "s.test-token-value-0123456789";
const DEK: [u8; 32] = [7; 32];

fn unb64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}
fn b64url(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}
fn unb64url(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .unwrap()
}
fn body(r: &Request) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

/// Requests made with a wrong token get 403 with the token echoed back (a
/// careless client would leak it into its error).
async fn refuses_bad_tokens(server: &MockServer, header_name: &'static str) {
    Mock::given(method("POST"))
        .respond_with(move |r: &Request| {
            let sent = r
                .headers
                .get(header_name)
                .map(|v| v.to_str().unwrap().to_owned())
                .unwrap_or_default();
            ResponseTemplate::new(403).set_body_string(format!("bad token {sent}"))
        })
        .with_priority(10)
        .mount(server)
        .await;
}

// ---- Vault Transit ----

struct VaultEncrypt;
impl Respond for VaultEncrypt {
    fn respond(&self, r: &Request) -> ResponseTemplate {
        let pt = body(r)["plaintext"].as_str().unwrap().to_owned();
        ResponseTemplate::new(200).set_body_json(
            json!({ "data": { "ciphertext": format!("vault:v3:{pt}"), "key_version": 3 } }),
        )
    }
}
struct VaultDecrypt;
impl Respond for VaultDecrypt {
    fn respond(&self, r: &Request) -> ResponseTemplate {
        let ct = body(r)["ciphertext"].as_str().unwrap().to_owned();
        let pt = ct.rsplit(':').next().unwrap().to_owned();
        ResponseTemplate::new(200).set_body_json(json!({ "data": { "plaintext": pt } }))
    }
}

async fn vault() -> (MockServer, VaultTransit) {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/transit/forge/encrypt/tenants"))
        .and(header("x-vault-token", TOKEN))
        .respond_with(VaultEncrypt)
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/transit/forge/decrypt/tenants"))
        .and(header("x-vault-token", TOKEN))
        .respond_with(VaultDecrypt)
        .mount(&s)
        .await;
    refuses_bad_tokens(&s, "x-vault-token").await;
    let v = VaultTransit::new(&format!("{}/transit/forge/tenants", s.uri()))
        .unwrap()
        .with_token(TOKEN);
    (s, v)
}

#[tokio::test]
async fn vault_round_trip_and_version() {
    let (_s, v) = vault().await;
    let (wrapped, id) = v.wrap(&DEK).await.unwrap();
    assert_eq!(id, "vault-transit:transit/forge/tenants:v3");
    assert_eq!(&v.unwrap(&wrapped, &id).await.unwrap()[..], &DEK);
    // Another key's id is refused without asking Vault.
    let err = v
        .unwrap(&wrapped, "vault-transit:transit/other/tenants:v3")
        .await
        .unwrap_err();
    assert!(err.contains("other"), "{err}");
}

#[tokio::test]
async fn vault_token_never_in_errors() {
    let (_s, v) = vault().await;
    let bad = v.with_token("s.WRONG-secret-token");
    let err = bad.wrap(&DEK).await.unwrap_err();
    assert!(err.contains("403"), "{err}");
    assert!(!err.contains("WRONG-secret"), "{err}");
}

// ---- Google Cloud KMS ----

const GCP_KEY: &str = "projects/p/locations/global/keyRings/r/cryptoKeys/k";

struct GcpEncrypt;
impl Respond for GcpEncrypt {
    fn respond(&self, r: &Request) -> ResponseTemplate {
        let b = body(r);
        let aad = b["additionalAuthenticatedData"]
            .as_str()
            .unwrap_or_default();
        if unb64(aad) != b"mcp-forge data key v1" {
            return ResponseTemplate::new(400);
        }
        ResponseTemplate::new(200).set_body_json(json!({
            "name": format!("{GCP_KEY}/cryptoKeyVersions/5"),
            "ciphertext": b["plaintext"],
        }))
    }
}
struct GcpDecrypt;
impl Respond for GcpDecrypt {
    fn respond(&self, r: &Request) -> ResponseTemplate {
        let b = body(r);
        let aad = b["additionalAuthenticatedData"]
            .as_str()
            .unwrap_or_default();
        if unb64(aad) != b"mcp-forge data key v1" {
            return ResponseTemplate::new(400);
        }
        ResponseTemplate::new(200).set_body_json(json!({ "plaintext": b["ciphertext"] }))
    }
}

async fn gcp() -> (MockServer, GcpKms) {
    let s = MockServer::start().await;
    let bearer = format!("Bearer {TOKEN}");
    Mock::given(method("POST"))
        .and(path(format!("/v1/{GCP_KEY}:encrypt")))
        .and(header("authorization", bearer.as_str()))
        .respond_with(GcpEncrypt)
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/v1/{GCP_KEY}:decrypt")))
        .and(header("authorization", bearer.as_str()))
        .respond_with(GcpDecrypt)
        .mount(&s)
        .await;
    refuses_bad_tokens(&s, "authorization").await;
    let k = GcpKms::new(GCP_KEY)
        .unwrap()
        .with_endpoint(&s.uri())
        .with_token(TOKEN);
    (s, k)
}

#[tokio::test]
async fn gcp_round_trip_and_version() {
    let (_s, k) = gcp().await;
    let (wrapped, id) = k.wrap(&DEK).await.unwrap();
    assert_eq!(id, format!("gcp-kms:{GCP_KEY}:v5"));
    assert_eq!(&k.unwrap(&wrapped, &id).await.unwrap()[..], &DEK);
    let err = k
        .unwrap(
            &wrapped,
            "gcp-kms:projects/p/locations/global/keyRings/r/cryptoKeys/other:v5",
        )
        .await
        .unwrap_err();
    assert!(err.contains("other"), "{err}");
}

#[tokio::test]
async fn gcp_token_from_metadata_and_never_in_errors() {
    let (s, _) = gcp().await;
    let md = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(
            "/computeMetadata/v1/instance/service-accounts/default/token",
        ))
        .and(header("metadata-flavor", "Google"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({ "access_token": TOKEN, "expires_in": 3599, "token_type": "Bearer" }),
        ))
        .expect(1)
        .mount(&md)
        .await;
    let k = GcpKms::new(GCP_KEY)
        .unwrap()
        .with_endpoint(&s.uri())
        .with_metadata_endpoint(&md.uri());
    let (w, id) = k.wrap(&DEK).await.unwrap();
    // The token is cached: one metadata request for both calls.
    k.unwrap(&w, &id).await.unwrap();
    let bad = GcpKms::new(GCP_KEY)
        .unwrap()
        .with_endpoint(&s.uri())
        .with_token("ya29.WRONG-secret-token");
    let err = bad.wrap(&DEK).await.unwrap_err();
    assert!(err.contains("403"), "{err}");
    assert!(!err.contains("WRONG-secret"), "{err}");
}

// ---- Azure Key Vault ----

struct AzureWrap(String);
impl Respond for AzureWrap {
    fn respond(&self, r: &Request) -> ResponseTemplate {
        let b = body(r);
        assert_eq!(b["alg"], "RSA-OAEP-256");
        ResponseTemplate::new(200).set_body_json(json!({
            "kid": format!("{}/keys/forge/abc123", self.0),
            "value": b["value"],
        }))
    }
}
struct AzureUnwrap;
impl Respond for AzureUnwrap {
    fn respond(&self, r: &Request) -> ResponseTemplate {
        let b = body(r);
        let _ = unb64url(b["value"].as_str().unwrap());
        ResponseTemplate::new(200).set_body_json(json!({ "value": b["value"] }))
    }
}

async fn azure() -> (MockServer, AzureKeyVault) {
    let s = MockServer::start().await;
    let bearer = format!("Bearer {TOKEN}");
    Mock::given(method("POST"))
        .and(path("/keys/forge/wrapkey"))
        .and(header("authorization", bearer.as_str()))
        .respond_with(AzureWrap(s.uri()))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/keys/forge/abc123/unwrapkey"))
        .and(header("authorization", bearer.as_str()))
        .respond_with(AzureUnwrap)
        .mount(&s)
        .await;
    refuses_bad_tokens(&s, "authorization").await;
    let k = AzureKeyVault::new(&format!("{}/keys/forge", s.uri()))
        .unwrap()
        .with_token(TOKEN);
    (s, k)
}

#[tokio::test]
async fn azure_round_trip_and_version() {
    let (s, k) = azure().await;
    let (wrapped, id) = k.wrap(&DEK).await.unwrap();
    assert_eq!(id, format!("azure-kv:{}/keys/forge/abc123", s.uri()));
    // Azure has no associated data: the stored blob doesn't hold the key
    // in the clear even though this mock "wraps" by echoing.
    assert!(!wrapped.windows(DEK.len()).any(|w| w == DEK));
    assert_eq!(&k.unwrap(&wrapped, &id).await.unwrap()[..], &DEK);
    // A key on another host is refused without a request.
    let err = k
        .unwrap(
            &wrapped,
            "azure-kv:https://evil.example.com/keys/forge/abc123",
        )
        .await
        .unwrap_err();
    assert!(err.contains("evil.example.com"), "{err}");
    let _ = b64url(&DEK);
}

#[tokio::test]
async fn azure_token_from_imds_and_never_in_errors() {
    let (s, _) = azure().await;
    let imds = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/metadata/identity/oauth2/token"))
        .and(header("metadata", "true"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "access_token": TOKEN, "expires_in": "3599" })),
        )
        .expect(1)
        .mount(&imds)
        .await;
    let k = AzureKeyVault::new(&format!("{}/keys/forge", s.uri()))
        .unwrap()
        .with_imds_endpoint(&imds.uri());
    let (w, id) = k.wrap(&DEK).await.unwrap();
    k.unwrap(&w, &id).await.unwrap();
    let bad = AzureKeyVault::new(&format!("{}/keys/forge", s.uri()))
        .unwrap()
        .with_token("eyJ.WRONG-secret-token");
    let err = bad.wrap(&DEK).await.unwrap_err();
    assert!(err.contains("403"), "{err}");
    assert!(!err.contains("WRONG-secret"), "{err}");
}

#[test]
fn specs_parse() {
    assert!(
        key_provider_from_env("vault-transit:https://vault.example.com:8200/transit/forge").is_ok()
    );
    assert!(key_provider_from_env("vault-transit:https://vault.example.com").is_err());
    assert!(key_provider_from_env(&format!("gcp-kms:{GCP_KEY}")).is_ok());
    assert!(key_provider_from_env("gcp-kms:projects/p").is_err());
    assert!(key_provider_from_env("azure-kv:https://forge.vault.azure.net/keys/tenants").is_ok());
    // Plain http only to this machine.
    assert!(key_provider_from_env("azure-kv:http://forge.vault.azure.net/keys/tenants").is_err());
    assert!(key_provider_from_env("azure-kv:https://forge.vault.azure.net/secrets/x").is_err());
}
