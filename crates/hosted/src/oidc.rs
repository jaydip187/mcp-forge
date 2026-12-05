//! OpenID Connect relying-party pieces: checking an ID token against the
//! identity provider's published keys, and building the sign-in URL.
//!
//! Only RS256 and ES256 are accepted: `none`, the HMAC family and anything
//! else is refused before a key is even looked up.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use ring::signature::{self, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Clock skew allowed on `exp` and `iat`, in seconds.
const SKEW: i64 = 60;

/// The identity provider's key set (`jwks_uri`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Jwks {
    #[serde(default)]
    pub keys: Vec<Jwk>,
}

/// One published key. Unknown members are ignored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Jwk {
    pub kty: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    #[serde(default, rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crv: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<String>,
}

/// What a verified ID token says about the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdClaims {
    pub iss: String,
    pub sub: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdTokenError {
    /// Not three base64url parts of JSON.
    Malformed,
    /// An algorithm other than RS256 or ES256.
    UnsupportedAlg(String),
    /// No published key fits; the caller may refetch the key set once.
    UnknownKey,
    BadSignature,
    /// The signature is good but a claim doesn't fit (which one).
    Claims(&'static str),
}

impl std::fmt::Display for IdTokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed => f.write_str("the ID token is malformed"),
            Self::UnsupportedAlg(a) => {
                write!(f, "the ID token uses an unsupported algorithm ({a})")
            }
            Self::UnknownKey => f.write_str("the ID token is signed with an unknown key"),
            Self::BadSignature => f.write_str("the ID token's signature is invalid"),
            Self::Claims(c) => write!(f, "the ID token's {c} claim is wrong"),
        }
    }
}

impl std::error::Error for IdTokenError {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Alg {
    Rs256,
    Es256,
}

fn b64(s: &str) -> Result<Vec<u8>, IdTokenError> {
    B64.decode(s.trim_end_matches('='))
        .map_err(|_| IdTokenError::Malformed)
}

fn key_for<'a>(jwks: &'a Jwks, alg: Alg, kid: Option<&str>) -> Option<&'a Jwk> {
    let kty = match alg {
        Alg::Rs256 => "RSA",
        Alg::Es256 => "EC",
    };
    jwks.keys.iter().find(|k| {
        k.kty == kty
            && k.use_.as_deref().is_none_or(|u| u == "sig")
            && match kid {
                Some(kid) => k.kid.as_deref() == Some(kid),
                None => true,
            }
    })
}

fn check_signature(key: &Jwk, alg: Alg, input: &[u8], sig: &[u8]) -> Result<(), IdTokenError> {
    let ok = match alg {
        Alg::Rs256 => {
            let (Some(n), Some(e)) = (&key.n, &key.e) else {
                return Err(IdTokenError::UnknownKey);
            };
            signature::RsaPublicKeyComponents {
                n: b64(n)?,
                e: b64(e)?,
            }
            .verify(&signature::RSA_PKCS1_2048_8192_SHA256, input, sig)
            .is_ok()
        }
        Alg::Es256 => {
            let (Some(x), Some(y)) = (&key.x, &key.y) else {
                return Err(IdTokenError::UnknownKey);
            };
            if key.crv.as_deref() != Some("P-256") {
                return Err(IdTokenError::UnknownKey);
            }
            let (x, y) = (b64(x)?, b64(y)?);
            if x.len() != 32 || y.len() != 32 {
                return Err(IdTokenError::UnknownKey);
            }
            let mut point = Vec::with_capacity(65);
            point.push(4);
            point.extend_from_slice(&x);
            point.extend_from_slice(&y);
            UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, point)
                .verify(input, sig)
                .is_ok()
        }
    };
    if ok {
        Ok(())
    } else {
        Err(IdTokenError::BadSignature)
    }
}

fn str_claim<'a>(c: &'a Value, name: &str) -> Option<&'a str> {
    c.get(name).and_then(Value::as_str)
}

/// The claims of `token` once its RS256 or ES256 signature checks out
/// against `jwks` (any other algorithm is refused first).
fn signed_claims(token: &str, jwks: &Jwks) -> Result<Value, IdTokenError> {
    let mut parts = token.split('.');
    let (Some(h), Some(p), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(IdTokenError::Malformed);
    };
    let header: Value = serde_json::from_slice(&b64(h)?).map_err(|_| IdTokenError::Malformed)?;
    let alg = match str_claim(&header, "alg") {
        Some("RS256") => Alg::Rs256,
        Some("ES256") => Alg::Es256,
        other => return Err(IdTokenError::UnsupportedAlg(other.unwrap_or("").to_owned())),
    };
    let sig = b64(s)?;
    if sig.is_empty() {
        return Err(IdTokenError::Malformed);
    }
    let key = key_for(jwks, alg, str_claim(&header, "kid")).ok_or(IdTokenError::UnknownKey)?;
    let input_len = h.len() + 1 + p.len();
    check_signature(key, alg, &token.as_bytes()[..input_len], &sig)?;

    serde_json::from_slice(&b64(p)?).map_err(|_| IdTokenError::Malformed)
}

/// Checks an access-token JWT from the operator's authorization server:
/// the signature, `iss`, `aud` (a string or an array holding any of
/// `audiences`), `exp` (required), `nbf` and `iat` (60 s skew) and a
/// non-empty `sub`. Returns all the claims. `now` is Unix seconds.
pub fn verify_access_jwt(
    token: &str,
    jwks: &Jwks,
    issuer: &str,
    audiences: &[String],
    now: i64,
) -> Result<Value, IdTokenError> {
    let c = signed_claims(token, jwks)?;
    if str_claim(&c, "iss") != Some(issuer) {
        return Err(IdTokenError::Claims("iss"));
    }
    let fits = |v: &Value| v.as_str().is_some_and(|a| audiences.iter().any(|x| x == a));
    let aud_ok = match c.get("aud") {
        Some(Value::Array(a)) => a.iter().any(fits),
        Some(v) => fits(v),
        None => false,
    };
    if !aud_ok {
        return Err(IdTokenError::Claims("aud"));
    }
    match c.get("exp").and_then(Value::as_i64) {
        Some(exp) if exp + SKEW > now => {}
        _ => return Err(IdTokenError::Claims("exp")),
    }
    if c.get("nbf")
        .and_then(Value::as_i64)
        .is_some_and(|nbf| nbf > now + SKEW)
    {
        return Err(IdTokenError::Claims("nbf"));
    }
    if c.get("iat")
        .and_then(Value::as_i64)
        .is_some_and(|iat| iat > now + SKEW)
    {
        return Err(IdTokenError::Claims("iat"));
    }
    if str_claim(&c, "sub").is_none_or(|s| s.is_empty()) {
        return Err(IdTokenError::Claims("sub"));
    }
    Ok(c)
}

/// Checks an ID token: the signature against `jwks`, then `iss`, `aud`
/// (a string or an array containing `audience`), `exp`/`iat` (60 s skew),
/// `nonce` and a non-empty `sub`. `now` is Unix seconds.
pub fn verify_id_token(
    token: &str,
    jwks: &Jwks,
    issuer: &str,
    audience: &str,
    nonce: &str,
    now: i64,
) -> Result<IdClaims, IdTokenError> {
    let c = signed_claims(token, jwks)?;
    if str_claim(&c, "iss") != Some(issuer) {
        return Err(IdTokenError::Claims("iss"));
    }
    let aud_ok = match c.get("aud") {
        Some(Value::String(a)) => a == audience,
        Some(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some(audience)),
        _ => false,
    };
    if !aud_ok {
        return Err(IdTokenError::Claims("aud"));
    }
    match c.get("exp").and_then(Value::as_i64) {
        Some(exp) if exp + SKEW > now => {}
        _ => return Err(IdTokenError::Claims("exp")),
    }
    if c.get("iat")
        .and_then(Value::as_i64)
        .is_some_and(|iat| iat > now + SKEW)
    {
        return Err(IdTokenError::Claims("iat"));
    }
    if str_claim(&c, "nonce") != Some(nonce) {
        return Err(IdTokenError::Claims("nonce"));
    }
    let sub = match str_claim(&c, "sub") {
        Some(s) if !s.is_empty() => s.to_owned(),
        _ => return Err(IdTokenError::Claims("sub")),
    };
    // Some providers send the flag as a string.
    let email_verified = match c.get("email_verified") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    };
    Ok(IdClaims {
        iss: issuer.to_owned(),
        sub,
        email: str_claim(&c, "email").map(str::to_owned),
        email_verified,
        name: str_claim(&c, "name").map(str::to_owned),
    })
}

/// The provider's authorization URL for a code + PKCE (S256) sign-in.
pub fn authorize_url(
    endpoint: &str,
    client_id: &str,
    redirect_uri: &str,
    scopes: &str,
    state: &str,
    nonce: &str,
    challenge: &str,
) -> String {
    let mut u = match url::Url::parse(endpoint) {
        Ok(u) => u,
        Err(_) => return endpoint.to_owned(),
    };
    u.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", scopes)
        .append_pair("state", state)
        .append_pair("nonce", nonce)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256");
    u.into()
}
