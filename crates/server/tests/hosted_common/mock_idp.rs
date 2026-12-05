//! An OpenID Connect provider inside the test process: discovery, JWKS,
//! an authorize endpoint that signs in whoever `sign_in_as` named, and a
//! token endpoint that returns an ES256-signed ID token.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Form, Query, State};
use axum::http::{header::LOCATION, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde_json::{json, Value};

pub const CLIENT_ID: &str = "forge-test-client";
pub const CLIENT_SECRET: &str = "forge-test-client-secret";

#[derive(Clone)]
struct User {
    sub: String,
    email: Option<String>,
    email_verified: bool,
}

struct Issued {
    user: User,
    nonce: String,
    challenge: String,
    redirect_uri: String,
}

struct Inner {
    issuer: String,
    key: EcdsaKeyPair,
    user: Mutex<Option<User>>,
    codes: Mutex<HashMap<String, Issued>>,
    /// What the last authorize request asked for.
    last_authorize: Mutex<HashMap<String, String>>,
    jwks_fetches: std::sync::atomic::AtomicUsize,
}

#[derive(Clone)]
pub struct MockIdp {
    inner: Arc<Inner>,
    pub addr: SocketAddr,
}

impl MockIdp {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let rng = SystemRandom::new();
        let pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pk8.as_ref(), &rng).unwrap();
        let inner = Arc::new(Inner {
            issuer: format!("http://{addr}"),
            key,
            user: Mutex::default(),
            codes: Mutex::default(),
            last_authorize: Mutex::default(),
            jwks_fetches: Default::default(),
        });
        let app = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .with_state(inner.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { inner, addr }
    }

    /// A JWT with `claims`, signed with this provider's published key.
    pub fn mint(&self, claims: &Value) -> String {
        self.mint_with(
            &json!({ "alg": "ES256", "kid": "test-key", "typ": "JWT" }),
            claims,
        )
    }

    /// A JWT with any header (the signature is ES256 whatever it says).
    pub fn mint_with(&self, header: &Value, claims: &Value) -> String {
        let input = format!(
            "{}.{}",
            B64.encode(header.to_string()),
            B64.encode(claims.to_string())
        );
        let sig = self
            .inner
            .key
            .sign(&SystemRandom::new(), input.as_bytes())
            .unwrap();
        format!("{input}.{}", B64.encode(sig.as_ref()))
    }

    /// How many times the key set was fetched.
    pub fn jwks_fetches(&self) -> usize {
        self.inner
            .jwks_fetches
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn issuer(&self) -> String {
        self.inner.issuer.clone()
    }

    /// Who the next sign-in at this provider is.
    pub fn sign_in_as(&self, sub: &str, email: Option<&str>, email_verified: bool) {
        *self.inner.user.lock().unwrap() = Some(User {
            sub: sub.into(),
            email: email.map(str::to_owned),
            email_verified,
        });
    }

    pub fn last_authorize(&self) -> HashMap<String, String> {
        self.inner.last_authorize.lock().unwrap().clone()
    }
}

async fn discovery(State(s): State<Arc<Inner>>) -> Json<Value> {
    let i = &s.issuer;
    Json(json!({
        "issuer": i,
        "authorization_endpoint": format!("{i}/authorize"),
        "token_endpoint": format!("{i}/token"),
        "jwks_uri": format!("{i}/jwks"),
        "response_types_supported": ["code"],
        "id_token_signing_alg_values_supported": ["ES256"],
    }))
}

async fn jwks(State(s): State<Arc<Inner>>) -> Json<Value> {
    s.jwks_fetches
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let p = s.key.public_key().as_ref();
    Json(json!({ "keys": [{
        "kty": "EC", "crv": "P-256", "kid": "test-key", "alg": "ES256", "use": "sig",
        "x": B64.encode(&p[1..33]), "y": B64.encode(&p[33..65]),
    }]}))
}

async fn authorize(
    State(s): State<Arc<Inner>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    *s.last_authorize.lock().unwrap() = q.clone();
    let Some(user) = s.user.lock().unwrap().clone() else {
        return (
            StatusCode::UNAUTHORIZED,
            "nobody is signed in at the mock IdP",
        )
            .into_response();
    };
    if q.get("client_id").map(String::as_str) != Some(CLIENT_ID)
        || q.get("code_challenge_method").map(String::as_str) != Some("S256")
    {
        return (StatusCode::BAD_REQUEST, "bad authorize request").into_response();
    }
    let code = format!("code-{}", uuid::Uuid::new_v4().simple());
    let redirect_uri = q["redirect_uri"].clone();
    s.codes.lock().unwrap().insert(
        code.clone(),
        Issued {
            user,
            nonce: q.get("nonce").cloned().unwrap_or_default(),
            challenge: q.get("code_challenge").cloned().unwrap_or_default(),
            redirect_uri: redirect_uri.clone(),
        },
    );
    let mut u = url::Url::parse(&redirect_uri).unwrap();
    u.query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", q.get("state").map(String::as_str).unwrap_or(""));
    (StatusCode::FOUND, [(LOCATION, u.to_string())]).into_response()
}

fn challenge(verifier: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
    B64.encode(d.as_ref())
}

async fn token(State(s): State<Arc<Inner>>, Form(f): Form<HashMap<String, String>>) -> Response {
    let bad = |m: &str| (StatusCode::BAD_REQUEST, Json(json!({ "error": m }))).into_response();
    if f.get("client_id").map(String::as_str) != Some(CLIENT_ID)
        || f.get("client_secret").map(String::as_str) != Some(CLIENT_SECRET)
    {
        return bad("invalid_client");
    }
    let Some(issued) = f
        .get("code")
        .and_then(|c| s.codes.lock().unwrap().remove(c))
    else {
        return bad("invalid_grant");
    };
    if f.get("redirect_uri") != Some(&issued.redirect_uri)
        || f.get("code_verifier").map(|v| challenge(v)) != Some(issued.challenge.clone())
    {
        return bad("invalid_grant");
    }
    let now = chrono::Utc::now().timestamp();
    let mut claims = json!({
        "iss": s.issuer, "aud": CLIENT_ID, "sub": issued.user.sub, "nonce": issued.nonce,
        "iat": now, "exp": now + 300, "email_verified": issued.user.email_verified,
    });
    if let Some(e) = &issued.user.email {
        claims["email"] = json!(e);
    }
    let input = format!(
        "{}.{}",
        B64.encode(json!({ "alg": "ES256", "kid": "test-key", "typ": "JWT" }).to_string()),
        B64.encode(claims.to_string())
    );
    let sig = s.key.sign(&SystemRandom::new(), input.as_bytes()).unwrap();
    Json(json!({
        "access_token": "idp-access", "token_type": "Bearer", "expires_in": 300,
        "id_token": format!("{input}.{}", B64.encode(sig.as_ref())),
    }))
    .into_response()
}
