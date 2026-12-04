//! OIDC ID token verification.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use forge_hosted::oidc::{verify_id_token, IdTokenError, Jwks};
use ring::rand::SystemRandom;
use ring::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING, RSA_PKCS1_SHA256,
};
use serde_json::{json, Value};

const ISS: &str = "https://idp.test";
const AUD: &str = "forge-client";
const NONCE: &str = "n-123";
const NOW: i64 = 1_800_000_000;

fn ec_key() -> EcdsaKeyPair {
    let rng = SystemRandom::new();
    let pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pk8.as_ref(), &rng).unwrap()
}

fn rsa_key() -> RsaKeyPair {
    RsaKeyPair::from_pkcs8(include_bytes!("fixtures/rsa2048.pk8")).unwrap()
}

fn ec_jwks(k: &EcdsaKeyPair, kid: &str) -> Jwks {
    let p = k.public_key().as_ref();
    serde_json::from_value(json!({ "keys": [{
        "kty": "EC", "crv": "P-256", "kid": kid, "alg": "ES256",
        "x": B64.encode(&p[1..33]), "y": B64.encode(&p[33..65]),
    }]}))
    .unwrap()
}

fn rsa_jwks(k: &RsaKeyPair, kid: &str) -> Jwks {
    let p: ring::rsa::PublicKeyComponents<Vec<u8>> = k.public().into();
    serde_json::from_value(json!({ "keys": [{
        "kty": "RSA", "kid": kid, "alg": "RS256",
        "n": B64.encode(&p.n),
        "e": B64.encode(&p.e),
    }]}))
    .unwrap()
}

fn claims() -> Value {
    json!({ "iss": ISS, "aud": AUD, "sub": "user-1", "nonce": NONCE,
            "exp": NOW + 300, "iat": NOW, "email": "alice@acme.test",
            "email_verified": true, "name": "Alice" })
}

fn signing_input(header: &Value, claims: &Value) -> String {
    format!(
        "{}.{}",
        B64.encode(header.to_string()),
        B64.encode(claims.to_string())
    )
}

fn sign_ec(k: &EcdsaKeyPair, kid: &str, claims: &Value) -> String {
    let input = signing_input(&json!({ "alg": "ES256", "kid": kid, "typ": "JWT" }), claims);
    let sig = k.sign(&SystemRandom::new(), input.as_bytes()).unwrap();
    format!("{input}.{}", B64.encode(sig.as_ref()))
}

fn sign_rsa(k: &RsaKeyPair, kid: &str, claims: &Value) -> String {
    let input = signing_input(&json!({ "alg": "RS256", "kid": kid }), claims);
    let mut sig = vec![0; k.public().modulus_len()];
    k.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        input.as_bytes(),
        &mut sig,
    )
    .unwrap();
    format!("{input}.{}", B64.encode(sig))
}

#[test]
fn valid_es256_token_verifies() {
    let k = ec_key();
    let c = verify_id_token(
        &sign_ec(&k, "k1", &claims()),
        &ec_jwks(&k, "k1"),
        ISS,
        AUD,
        NONCE,
        NOW,
    )
    .unwrap();
    assert_eq!(c.iss, ISS);
    assert_eq!(c.sub, "user-1");
    assert_eq!(c.email.as_deref(), Some("alice@acme.test"));
    assert!(c.email_verified);
    assert_eq!(c.name.as_deref(), Some("Alice"));
}

#[test]
fn rs256_token_verifies() {
    let k = rsa_key();
    let c = verify_id_token(
        &sign_rsa(&k, "r1", &claims()),
        &rsa_jwks(&k, "r1"),
        ISS,
        AUD,
        NONCE,
        NOW,
    )
    .unwrap();
    assert_eq!(c.sub, "user-1");
}

#[test]
fn wrong_issuer_audience_nonce_rejected() {
    let k = ec_key();
    let jwks = ec_jwks(&k, "k1");
    for (field, bad) in [
        ("iss", "https://evil.test"),
        ("aud", "other"),
        ("nonce", "n-999"),
    ] {
        let mut c = claims();
        c[field] = json!(bad);
        let r = verify_id_token(&sign_ec(&k, "k1", &c), &jwks, ISS, AUD, NONCE, NOW);
        assert!(matches!(r, Err(IdTokenError::Claims(_))), "{field}: {r:?}");
    }
    let mut c = claims();
    c.as_object_mut().unwrap().remove("nonce");
    assert!(verify_id_token(&sign_ec(&k, "k1", &c), &jwks, ISS, AUD, NONCE, NOW).is_err());
}

#[test]
fn expired_token_rejected() {
    let k = ec_key();
    let mut c = claims();
    c["exp"] = json!(NOW - 61);
    let r = verify_id_token(
        &sign_ec(&k, "k1", &c),
        &ec_jwks(&k, "k1"),
        ISS,
        AUD,
        NONCE,
        NOW,
    );
    assert!(matches!(r, Err(IdTokenError::Claims(_))), "{r:?}");
    // Within the 60 s skew it's still fine.
    c["exp"] = json!(NOW - 30);
    assert!(verify_id_token(
        &sign_ec(&k, "k1", &c),
        &ec_jwks(&k, "k1"),
        ISS,
        AUD,
        NONCE,
        NOW
    )
    .is_ok());
}

#[test]
fn tampered_signature_rejected() {
    let k = ec_key();
    let t = sign_ec(&k, "k1", &claims());
    let (input, _) = t.rsplit_once('.').unwrap();
    let mut c = claims();
    c["sub"] = json!("admin");
    let forged_payload = B64.encode(c.to_string());
    let header = input.split('.').next().unwrap();
    let sig = t.rsplit('.').next().unwrap();
    let forged = format!("{header}.{forged_payload}.{sig}");
    let r = verify_id_token(&forged, &ec_jwks(&k, "k1"), ISS, AUD, NONCE, NOW);
    assert!(matches!(r, Err(IdTokenError::BadSignature)), "{r:?}");
    // Signed by another key with the same kid.
    let other = ec_key();
    let r = verify_id_token(
        &sign_ec(&other, "k1", &claims()),
        &ec_jwks(&k, "k1"),
        ISS,
        AUD,
        NONCE,
        NOW,
    );
    assert!(matches!(r, Err(IdTokenError::BadSignature)), "{r:?}");
}

#[test]
fn alg_none_and_hs256_rejected() {
    let k = ec_key();
    let jwks = ec_jwks(&k, "k1");
    for alg in ["none", "HS256", "RS512"] {
        let input = signing_input(&json!({ "alg": alg, "kid": "k1" }), &claims());
        let t = format!("{input}.{}", B64.encode(b"sig"));
        let r = verify_id_token(&t, &jwks, ISS, AUD, NONCE, NOW);
        assert!(
            matches!(r, Err(IdTokenError::UnsupportedAlg(_))),
            "{alg}: {r:?}"
        );
        let t = format!("{input}.");
        assert!(verify_id_token(&t, &jwks, ISS, AUD, NONCE, NOW).is_err());
    }
}

#[test]
fn unknown_kid_is_unknown_key() {
    let k = ec_key();
    let r = verify_id_token(
        &sign_ec(&k, "new", &claims()),
        &ec_jwks(&k, "old"),
        ISS,
        AUD,
        NONCE,
        NOW,
    );
    assert!(matches!(r, Err(IdTokenError::UnknownKey)), "{r:?}");
    // An RS256 token can't be checked with an EC key even with a matching kid.
    let r = rsa_key();
    let res = verify_id_token(
        &sign_rsa(&r, "k1", &claims()),
        &ec_jwks(&k, "k1"),
        ISS,
        AUD,
        NONCE,
        NOW,
    );
    assert!(matches!(res, Err(IdTokenError::UnknownKey)), "{res:?}");
}

#[test]
fn aud_array_accepted() {
    let k = ec_key();
    let mut c = claims();
    c["aud"] = json!(["someone-else", AUD]);
    assert!(verify_id_token(
        &sign_ec(&k, "k1", &c),
        &ec_jwks(&k, "k1"),
        ISS,
        AUD,
        NONCE,
        NOW
    )
    .is_ok());
    c["aud"] = json!(["someone-else"]);
    assert!(verify_id_token(
        &sign_ec(&k, "k1", &c),
        &ec_jwks(&k, "k1"),
        ISS,
        AUD,
        NONCE,
        NOW
    )
    .is_err());
}

#[test]
fn email_verified_defaults_false() {
    let k = ec_key();
    let mut c = claims();
    c.as_object_mut().unwrap().remove("email_verified");
    let v = verify_id_token(
        &sign_ec(&k, "k1", &c),
        &ec_jwks(&k, "k1"),
        ISS,
        AUD,
        NONCE,
        NOW,
    )
    .unwrap();
    assert!(!v.email_verified);
    c["email_verified"] = json!("true");
    let v = verify_id_token(
        &sign_ec(&k, "k1", &c),
        &ec_jwks(&k, "k1"),
        ISS,
        AUD,
        NONCE,
        NOW,
    )
    .unwrap();
    assert!(v.email_verified);
}

#[test]
fn authorize_url_carries_pkce_and_nonce() {
    let u = forge_hosted::oidc::authorize_url(
        "https://idp.test/authorize?x=1",
        "cid",
        "https://mcp.test/auth/oidc/callback",
        "openid email",
        "st",
        "nn",
        "ch",
    );
    let parsed = url::Url::parse(&u).unwrap();
    let q: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
    assert_eq!(q["x"], "1");
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["client_id"], "cid");
    assert_eq!(q["redirect_uri"], "https://mcp.test/auth/oidc/callback");
    assert_eq!(q["scope"], "openid email");
    assert_eq!(q["state"], "st");
    assert_eq!(q["nonce"], "nn");
    assert_eq!(q["code_challenge"], "ch");
    assert_eq!(q["code_challenge_method"], "S256");
}
