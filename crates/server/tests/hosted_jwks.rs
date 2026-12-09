//! Operator signing keys for identity assertions, published as a JWKS.
#![cfg(feature = "hosted")]

mod hosted_common;

use base64::Engine as _;
use forge_core::{AssertionClaims, IdentitySigner as _};
use hosted_common::{Hosted, BASE, BOOT};
use reqwest::Method;
use serde_json::{json, Value};

/// Rotation changes the shared key set: one test at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn b64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .unwrap()
}

async fn jwks(h: &Hosted, host: &str) -> Value {
    let r = h
        .http(host)
        .get(h.url(host, "/.well-known/jwks.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.headers()["cache-control"], "public, max-age=300");
    r.json().await.unwrap()
}

fn claims() -> AssertionClaims {
    AssertionClaims {
        audience: "https://api.example.com".into(),
        ttl_secs: 60,
        subject: "idp|priya".into(),
        email: Some("priya@example.com".into()),
        login: None,
        tenant: "acme".into(),
        tenant_id: uuid::Uuid::nil(),
        project: "shop".into(),
        tool: "list_orders".into(),
    }
}

/// Checks `jwt` against the JWKS and returns its claims.
fn verify(jwt: &str, set: &Value) -> Value {
    let mut parts = jwt.split('.');
    let (h, p, s) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let header: Value = serde_json::from_slice(&b64(h)).unwrap();
    assert_eq!(header["alg"], "ES256");
    let kid = header["kid"].as_str().unwrap();
    let key = set["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["kid"] == kid)
        .expect("the signing key is published");
    let mut point = vec![4u8];
    point.extend(b64(key["x"].as_str().unwrap()));
    point.extend(b64(key["y"].as_str().unwrap()));
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, &point)
        .verify(format!("{h}.{p}").as_bytes(), &b64(s))
        .expect("signature verifies");
    serde_json::from_slice(&b64(p)).unwrap()
}

#[tokio::test]
async fn jwks_has_public_keys_only() {
    let _serial = SERIAL.lock().await;
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let set = jwks(&h, BASE).await;
    let keys = set["keys"].as_array().unwrap();
    assert!(!keys.is_empty(), "{set}");
    for k in keys {
        assert_eq!(k["kty"], "EC");
        assert_eq!(k["crv"], "P-256");
        assert_eq!(k["use"], "sig");
        assert!(k.get("d").is_none(), "no private part: {k}");
    }
    // Every host serves the same set.
    assert_eq!(jwks(&h, &format!("acme.{BASE}")).await, set);
}

#[tokio::test]
async fn minted_jwt_verifies_against_jwks() {
    let _serial = SERIAL.lock().await;
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let jwt = h.state.signer.assertion(&claims()).await.unwrap();
    let c = verify(&jwt, &jwks(&h, BASE).await);
    assert_eq!(c["iss"], format!("https://{BASE}"));
    assert_eq!(c["aud"], "https://api.example.com");
    assert_eq!(c["sub"], "idp|priya");
    assert_eq!(c["email"], "priya@example.com");
    assert_eq!(c["tenant"], "acme");
    assert_eq!(c["project"], "shop");
    assert_eq!(c["tool"], "list_orders");
    let (iat, exp) = (c["iat"].as_i64().unwrap(), c["exp"].as_i64().unwrap());
    assert_eq!(exp - iat, 60);
    assert!(c["jti"].as_str().is_some_and(|j| j.len() >= 16));
    let other = h.state.signer.assertion(&claims()).await.unwrap();
    assert_ne!(verify(&other, &jwks(&h, BASE).await)["jti"], c["jti"]);
}

#[tokio::test]
async fn rotation_keeps_old_key_published() {
    let _serial = SERIAL.lock().await;
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let before = h.state.signer.assertion(&claims()).await.unwrap();
    let r = h
        .ok(Method::POST, "/signing-keys/rotate", Value::Null)
        .await;
    let new_kid = r["kid"].as_str().unwrap().to_owned();
    let after = h.state.signer.assertion(&claims()).await.unwrap();
    let set = jwks(&h, BASE).await;
    verify(&before, &set);
    verify(&after, &set);
    let header: Value = serde_json::from_slice(&b64(after.split('.').next().unwrap())).unwrap();
    assert_eq!(
        header["kid"],
        new_kid.as_str(),
        "new assertions use the new key"
    );
    assert!(!r.to_string().contains("\"d\""));
}

#[tokio::test]
async fn rotate_needs_scope() {
    let _serial = SERIAL.lock().await;
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let tok = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": "ro", "scopes": ["tenants:read"] }),
        )
        .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s, _) = h
        .api(Method::POST, "/signing-keys/rotate", &tok, Value::Null)
        .await;
    assert_eq!(s, 403);
    let (s, _) = h
        .api(Method::POST, "/signing-keys/rotate", BOOT, Value::Null)
        .await;
    assert_eq!(s, 200);
}
