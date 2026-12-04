//! Key wrapping (local key file, AWS KMS) and secret sealing.

use forge_core::TenantId;
use forge_hosted::keys::{key_provider_from_env, AwsKms, KeyProvider, LocalKek};
use forge_hosted::sealing::{open, seal};
use uuid::Uuid;
use wiremock::matchers::{header, header_regex, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn kek_file(contents: &str) -> tempfile::NamedTempFile {
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), contents).unwrap();
    f
}

const HEX_KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

#[tokio::test]
async fn local_kek_wraps_and_unwraps() {
    let f = kek_file(&format!("{HEX_KEY}\n"));
    let kek = LocalKek::from_file(f.path()).unwrap();
    let dek = [7u8; 32];
    let (wrapped, id) = kek.wrap(&dek).await.unwrap();
    assert!(id.starts_with("local:"), "{id}");
    assert_ne!(&wrapped[..], &dek[..]);
    assert_eq!(&kek.unwrap(&wrapped, &id).await.unwrap()[..], &dek[..]);
    // A different key file can't unwrap it.
    let other = LocalKek::from_file(kek_file(&HEX_KEY.replace("00", "ff")).path()).unwrap();
    assert!(other.unwrap(&wrapped, &id).await.is_err());
    // Nor can a tampered blob.
    let mut bad = wrapped.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(kek.unwrap(&bad, &id).await.is_err());
}

#[test]
fn local_kek_rejects_short_file() {
    assert!(LocalKek::from_file(kek_file("abcd").path()).is_err());
    assert!(LocalKek::from_file(kek_file(&"zz".repeat(32)).path()).is_err());
    assert!(LocalKek::from_file(std::path::Path::new("no/such/file")).is_err());
}

#[test]
fn provider_spec_parsing() {
    let f = kek_file(HEX_KEY);
    assert!(key_provider_from_env(&format!("local:{}", f.path().display())).is_ok());
    assert!(key_provider_from_env("aws-kms:arn:aws:kms:eu-west-1:111122223333:key/abc").is_ok());
    assert!(key_provider_from_env("aws-kms:not-an-arn").is_err());
    assert!(key_provider_from_env("vault:x").is_err());
}

#[tokio::test]
async fn aws_kms_signs_and_decrypts() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(header("x-amz-target", "TrentService.Decrypt"))
        .and(header_regex(
            "authorization",
            "^AWS4-HMAC-SHA256 Credential=AKIDTEST/",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "Plaintext": "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
            "KeyId": "arn:aws:kms:eu-west-1:111122223333:key/abc"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(header("x-amz-target", "TrentService.Encrypt"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "CiphertextBlob": "AQID",
            "KeyId": "arn:aws:kms:eu-west-1:111122223333:key/abc"
        })))
        .mount(&server)
        .await;
    let kms = AwsKms::new("arn:aws:kms:eu-west-1:111122223333:key/abc")
        .unwrap()
        .with_endpoint(&server.uri())
        .with_credentials("AKIDTEST", "secret", None);
    let (wrapped, id) = kms.wrap(&[7u8; 32]).await.unwrap();
    assert_eq!(
        (wrapped, id.as_str()),
        (
            vec![1, 2, 3],
            "aws-kms:arn:aws:kms:eu-west-1:111122223333:key/abc"
        )
    );
    let dek = kms.unwrap(&[1, 2, 3], &id).await.unwrap();
    assert_eq!(&dek[..], &[7u8; 32]);
}

#[test]
fn seal_binds_context() {
    let dek = [9u8; 32];
    let (t, s) = (TenantId(Uuid::new_v4()), Uuid::new_v4());
    let ct = seal(&dek, t, s, 1, "hunter2");
    assert!(!String::from_utf8_lossy(&ct).contains("hunter2"));
    assert_eq!(open(&dek, t, s, 1, &ct).unwrap().as_str(), "hunter2");
    assert!(open(&dek, TenantId(Uuid::new_v4()), s, 1, &ct).is_err());
    assert!(open(&dek, t, Uuid::new_v4(), 1, &ct).is_err());
    assert!(open(&dek, t, s, 2, &ct).is_err());
    assert!(open(&[8u8; 32], t, s, 1, &ct).is_err());
}
