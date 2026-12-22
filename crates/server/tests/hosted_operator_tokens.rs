//! Operator tokens: listing, regenerating and revoking them.

use std::net::SocketAddr;

use chrono::{Duration, Utc};
use mcp_forge::hosted::{router, startup, HostedArgs, HostedState};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");
const BASE: &str = "mcp.test";
const BOOT: &str = "bootstrap-token-for-tests-0123456789abcdef";

struct Harness {
    state: HostedState,
    addr: SocketAddr,
    _kek: tempfile::NamedTempFile,
}

impl Harness {
    async fn start() -> Option<Self> {
        forge_store::pg_test::store(NAME).await?;
        let kek = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(kek.path(), "7d".repeat(32)).unwrap();
        let args = HostedArgs {
            database_url: forge_store::pg_test::url_for(NAME, "forge_app"),
            operator_database_url: forge_store::pg_test::url_for(NAME, "forge_operator"),
            base_domain: Some(BASE.into()),
            kms: Some(format!("local:{}", kek.path().display())),
            public_scheme: "https".into(),
            bootstrap_token: Some(BOOT.into()),
            purge_grace_days: 30,
            ..Default::default()
        };
        let state = startup::prepare(&args).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Some(Self {
            state,
            addr,
            _kek: kek,
        })
    }

    fn http(&self, host: &str) -> reqwest::Client {
        reqwest::Client::builder()
            .resolve(host, self.addr)
            .build()
            .unwrap()
    }

    fn url(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.addr.port())
    }

    /// Calls the operator API on the base host.
    async fn api(&self, method: Method, path: &str, token: &str, body: Value) -> (u16, Value) {
        let mut req = self
            .http(BASE)
            .request(method, self.url(BASE, &format!("/operator/v1{path}")))
            .bearer_auth(token);
        if !body.is_null() {
            req = req.json(&body);
        }
        let r = req.send().await.unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let (status, v) = self.api(method.clone(), path, BOOT, body).await;
        assert!(
            (200..300).contains(&status),
            "{method} {path}: {status} {v}"
        );
        v
    }

    /// A new token with `scopes`: its id and the token.
    async fn token(&self, scopes: &[&str]) -> (String, String) {
        let v = self
            .ok(
                Method::POST,
                "/tokens",
                json!({ "name": unique("tok"), "scopes": scopes }),
            )
            .await;
        (
            v["id"].as_str().unwrap().to_owned(),
            v["token"].as_str().unwrap().to_owned(),
        )
    }

    async fn listed(&self, id: &str) -> Option<Value> {
        let all = self.ok(Method::GET, "/tokens", Value::Null).await;
        all.as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .cloned()
    }

    async fn whoami(&self, token: &str) -> u16 {
        self.api(Method::GET, "/whoami", token, Value::Null).await.0
    }
}

fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", Uuid::new_v4().simple())
}

fn assert_field(v: &Value, field: &str) {
    assert_eq!(v["error"]["fields"][0]["field"], field, "{v}");
}

#[tokio::test]
async fn listing_never_shows_a_token() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let (id, token) = h.token(&["tenants:read"]).await;
    let row = h.listed(&id).await.expect("listed");
    assert!(token.starts_with(row["prefix"].as_str().unwrap()), "{row}");
    assert_eq!(row["scopes"], json!(["tenants:read"]));
    let all = h.ok(Method::GET, "/tokens", Value::Null).await.to_string();
    assert!(!all.contains(&token) && !all.contains("hash"), "{all}");
}

#[tokio::test]
async fn regenerate_replaces_the_token() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let expires = Utc::now() + Duration::days(3);
    let made = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": unique("regen"), "scopes": ["tenants:read"], "expires_at": expires }),
        )
        .await;
    let (id, old) = (
        made["id"].as_str().unwrap(),
        made["token"].as_str().unwrap(),
    );
    assert_eq!(h.whoami(old).await, 200);
    let before = h.listed(id).await.unwrap();
    assert!(before["last_used_at"].is_string(), "{before}");

    let v = h
        .ok(
            Method::POST,
            &format!("/tokens/{id}/regenerate"),
            Value::Null,
        )
        .await;
    let new = v["token"].as_str().unwrap();
    assert_ne!(new, old);
    assert_eq!(h.whoami(old).await, 401);
    let after = h.listed(id).await.unwrap();
    for k in ["id", "name", "scopes", "expires_at", "created_at"] {
        assert_eq!(after[k], before[k], "{k}");
    }
    assert!(after["last_used_at"].is_null(), "{after}");
    assert!(new.starts_with(after["prefix"].as_str().unwrap()));
    assert_eq!(h.whoami(new).await, 200);

    let missing = format!("/tokens/{}/regenerate", Uuid::new_v4());
    assert_eq!(
        h.api(Method::POST, &missing, BOOT, Value::Null).await.0,
        404
    );
}

#[tokio::test]
async fn revoke_stops_the_token() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let (id, token) = h.token(&["tenants:read"]).await;
    let path = format!("/tokens/{id}");
    assert_eq!(h.api(Method::DELETE, &path, BOOT, Value::Null).await.0, 204);
    assert_eq!(h.whoami(&token).await, 401);
    assert!(h.listed(&id).await.is_none());
    assert_eq!(h.api(Method::DELETE, &path, BOOT, Value::Null).await.0, 404);
}

#[tokio::test]
async fn cannot_gain_scopes() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let (_, limited) = h.token(&["tokens:write"]).await;
    let (id, target) = h.token(&["tenants:read"]).await;
    let (s, v) = h
        .api(
            Method::POST,
            &format!("/tokens/{id}/regenerate"),
            &limited,
            Value::Null,
        )
        .await;
    assert_eq!(s, 403, "{v}");
    assert_eq!(h.whoami(&target).await, 200, "the target still works");
    let path = format!("/tokens/{id}");
    assert_eq!(
        h.api(Method::DELETE, &path, &limited, Value::Null).await.0,
        204,
        "taking access away is allowed"
    );
}

#[tokio::test]
async fn expired_token_needs_a_new_expiry() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let (t, old) = h
        .state
        .store
        .operator()
        .create_operator_token(
            &unique("expired"),
            &["tenants:read"],
            Some(Utc::now() - Duration::hours(1)),
        )
        .await
        .unwrap();
    assert_eq!(h.whoami(&old).await, 401);
    let path = format!("/tokens/{}/regenerate", t.id);
    let (s, v) = h.api(Method::POST, &path, BOOT, Value::Null).await;
    assert_eq!(s, 422, "{v}");
    assert_field(&v, "expires_at");
    let v = h
        .ok(
            Method::POST,
            &path,
            json!({ "expires_at": Utc::now() + Duration::days(1) }),
        )
        .await;
    assert_eq!(h.whoami(v["token"].as_str().unwrap()).await, 200);
}

#[tokio::test]
async fn past_expiry_is_refused() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let past = Utc::now() - Duration::minutes(1);
    let (id, token) = h.token(&["tenants:read"]).await;
    for (path, body) in [
        (
            "/tokens".to_owned(),
            json!({ "name": unique("past"), "scopes": ["tenants:read"], "expires_at": past }),
        ),
        (
            format!("/tokens/{id}/regenerate"),
            json!({ "expires_at": past }),
        ),
    ] {
        let (s, v) = h.api(Method::POST, &path, BOOT, body).await;
        assert_eq!(s, 422, "{path}: {v}");
        assert_field(&v, "expires_at");
    }
    assert_eq!(h.whoami(&token).await, 200, "a refused change does nothing");
}

#[tokio::test]
async fn needs_tokens_write() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let (id, reader) = h.token(&["tenants:read"]).await;
    for (m, path) in [
        (Method::GET, "/tokens".to_owned()),
        (Method::POST, format!("/tokens/{id}/regenerate")),
        (Method::DELETE, format!("/tokens/{id}")),
    ] {
        let (s, v) = h.api(m.clone(), &path, &reader, Value::Null).await;
        assert_eq!(s, 403, "{m} {path}: {v}");
    }
}

#[tokio::test]
async fn changes_are_audited() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let (id, old) = h.token(&["tenants:read"]).await;
    let v = h
        .ok(
            Method::POST,
            &format!("/tokens/{id}/regenerate"),
            Value::Null,
        )
        .await;
    h.api(Method::DELETE, &format!("/tokens/{id}"), BOOT, Value::Null)
        .await;
    let audit = h
        .ok(Method::GET, "/audit?limit=1000", Value::Null)
        .await
        .to_string();
    assert!(
        audit.contains(&format!("/tokens/{id}/regenerate")),
        "{audit}"
    );
    assert!(audit.contains("DELETE"), "{audit}");
    for t in [old.as_str(), v["token"].as_str().unwrap()] {
        assert!(!audit.contains(t));
    }
}
