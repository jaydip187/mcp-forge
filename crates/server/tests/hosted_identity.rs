//! Passing the signed-in person upstream: identity assertions.
#![cfg(feature = "hosted")]

mod hosted_common;

use base64::Engine as _;
use forge_core::{MemberRole, TenantId};
use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn b64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .unwrap()
}

/// Checks `jwt` against the server's JWKS and returns its claims.
async fn verify(h: &Hosted, jwt: &str) -> Value {
    let set: Value = h
        .http(BASE)
        .get(h.url(BASE, "/.well-known/jwks.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut parts = jwt.split('.');
    let (hd, p, s) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let header: Value = serde_json::from_slice(&b64(hd)).unwrap();
    let key = set["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["kid"] == header["kid"])
        .expect("published key");
    let mut point = vec![4u8];
    point.extend(b64(key["x"].as_str().unwrap()));
    point.extend(b64(key["y"].as_str().unwrap()));
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, &point)
        .verify(format!("{hd}.{p}").as_bytes(), &b64(s))
        .expect("signature verifies");
    serde_json::from_slice(&b64(p)).unwrap()
}

/// Tenant `slug` with project `shop` whose tool `list_orders` calls
/// `upstream` with an identity assertion (and a service key).
async fn setup(h: &Hosted, slug: &str, upstream: &MockServer) -> TenantId {
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": slug, "name": slug }),
        )
        .await;
    let tid = TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let bundle = json!({
        "version": 1,
        "auth_configs": [{
            "name": "who",
            "kind": { "type": "identity_assertion", "audience": "https://api.example.com" },
            "secret_ref": "env:SVC_KEY"
        }],
        "tools": [{
            "name": "list_orders", "description": "List my orders",
            "kind": { "type": "http", "method": "GET", "base_url": upstream.uri(), "path_template": "/orders" },
            "auth": "who"
        }]
    })
    .to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    h.ok(
        Method::PUT,
        &format!("/tenants/{slug}/secrets/SVC_KEY"),
        json!({ "value": "svc-secret-1" }),
    )
    .await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{slug}/projects/shop/tools/list_orders"),
        json!({ "enabled": true }),
    )
    .await;
    tid
}

/// An OAuth access token for `subject` (a member of the tenant) on `shop`.
async fn signed_in(h: &Hosted, tid: TenantId, subject: &str, email: &str) -> String {
    let ident = h
        .state
        .store
        .operator()
        .upsert_identity("https://idp.test", subject, Some(email), Some("Priya"))
        .await
        .unwrap();
    let ts = h.state.store.tenant(tid);
    ts.put_identity_member(&ident, MemberRole::Member, "test")
        .await
        .unwrap();
    let shop = ts.get_project_by_slug("shop").await.unwrap();
    let (client, _) = ts
        .register_oauth_client("Claude", &["https://claude.ai/cb".into()], "none")
        .await
        .unwrap();
    ts.create_oauth_grant(
        &client.client_id,
        shop.id,
        Some(email),
        Some(ident.id),
        chrono::Duration::hours(1),
        chrono::Duration::days(30),
    )
    .await
    .unwrap()
    .access_token
}

async fn upstream() -> MockServer {
    let u = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "orders": ["A-1"] })))
        .mount(&u)
        .await;
    u
}

#[tokio::test]
async fn assertion_reaches_upstream_and_verifies() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let u = upstream().await;
    let tid = setup(&h, "acme", &u).await;
    let token = signed_in(&h, tid, "idp|priya", "priya@acme.test").await;
    let c = h.connect("acme", "shop", &token).await;
    let (is_error, text) = call(&c, "list_orders").await;
    assert!(!is_error, "{text}");
    c.cancel().await.unwrap();

    let reqs = u.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert_eq!(r.headers["authorization"], "Bearer svc-secret-1");
    let jwt = r.headers["x-forge-identity"].to_str().unwrap();
    let claims = verify(&h, jwt).await;
    assert_eq!(claims["sub"], "idp|priya");
    assert_eq!(claims["email"], "priya@acme.test");
    assert_eq!(claims["aud"], "https://api.example.com");
    assert_eq!(claims["tenant"], "acme");
    assert_eq!(claims["tenant_id"], tid.0.to_string());
    assert_eq!(claims["project"], "shop");
    assert_eq!(claims["tool"], "list_orders");
    assert_eq!(
        claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
        60
    );
    // The assertion never reaches the call log.
    let calls = h
        .state
        .store
        .tenant(tid)
        .list_calls(
            h.state
                .store
                .tenant(tid)
                .get_project_by_slug("shop")
                .await
                .unwrap()
                .id,
            &forge_store::CallFilter::default(),
            10,
        )
        .await
        .unwrap();
    assert!(!serde_json::to_string(&calls).unwrap().contains(jwt));
}

#[tokio::test]
async fn access_key_call_needs_a_person() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let u = upstream().await;
    setup(&h, "globex", &u).await;
    let key = h
        .ok(
            Method::POST,
            "/tenants/globex/projects/shop/keys",
            json!({ "name": "agent" }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let c = h.connect("globex", "shop", &key).await;
    let (is_error, text) = call(&c, "list_orders").await;
    c.cancel().await.unwrap();
    assert!(is_error);
    assert!(
        text.contains(
            "tool `list_orders` needs a signed-in person: connect with OAuth sign-in, not an access key"
        ),
        "{text}"
    );
    assert!(
        u.received_requests().await.unwrap().is_empty(),
        "nothing sent upstream"
    );
}

/// Tenant `slug` whose tool `repos` uses a per-person OAuth connection to
/// `upstream`.
async fn setup_oauth(h: &Hosted, slug: &str, upstream: &MockServer) -> TenantId {
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": slug, "name": slug }),
        )
        .await;
    let tid = TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let bundle = json!({
        "version": 1,
        "auth_configs": [{
            "name": "gh",
            "kind": {
                "type": "oauth2_authorization_code",
                "auth_url": format!("{}/authorize", upstream.uri()),
                "token_url": format!("{}/token", upstream.uri()),
                "client_id": "forge"
            },
            "secret_ref": "env:GH_SECRET"
        }],
        "tools": [{
            "name": "repos", "description": "My repos",
            "kind": { "type": "http", "method": "GET", "base_url": upstream.uri(), "path_template": "/orders" },
            "auth": "gh"
        }]
    })
    .to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    h.ok(
        Method::PUT,
        &format!("/tenants/{slug}/secrets/GH_SECRET"),
        json!({ "value": "client-secret" }),
    )
    .await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{slug}/projects/shop/tools/repos"),
        json!({ "enabled": true }),
    )
    .await;
    tid
}

#[tokio::test]
async fn upstream_oauth_is_per_person() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let u = upstream().await;
    let tid = setup_oauth(&h, "initech", &u).await;
    let alice = signed_in(&h, tid, "idp|alice", "alice@initech.test").await;
    let bob = signed_in(&h, tid, "idp|bob", "bob@initech.test").await;
    // Alice connected her account; Bob didn't.
    let ts = h.state.store.tenant(tid);
    let shop = ts.get_project_by_slug("shop").await.unwrap();
    let gh = ts.list_auth_configs(shop.id).await.unwrap()[0].id;
    let alice_id = h
        .state
        .store
        .operator()
        .upsert_identity("https://idp.test", "idp|alice", None, None)
        .await
        .unwrap()
        .id;
    let token = forge_store::OAuthToken {
        access_token: "alice-gh-token".into(),
        refresh_token: None,
        expires_at: Some(chrono::Utc::now() + chrono::Duration::hours(1)),
        scope: None,
        connected_at: chrono::Utc::now(),
        connected_by: Some("alice@initech.test".into()),
    };
    h.state
        .exec
        .tokens
        .put(&ts, gh, Some(alice_id), &token)
        .await
        .unwrap();

    let c = h.connect("initech", "shop", &alice).await;
    let (is_error, text) = call(&c, "repos").await;
    c.cancel().await.unwrap();
    assert!(!is_error, "{text}");
    let reqs = u.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].headers["authorization"], "Bearer alice-gh-token");

    let c = h.connect("initech", "shop", &bob).await;
    let (is_error, text) = call(&c, "repos").await;
    c.cancel().await.unwrap();
    assert!(is_error);
    assert!(
        text.contains("isn't connected yet: connect it from Connections in your workspace portal"),
        "{text}"
    );

    let key = h
        .ok(
            Method::POST,
            "/tenants/initech/projects/shop/keys",
            json!({ "name": "agent" }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let c = h.connect("initech", "shop", &key).await;
    let (is_error, text) = call(&c, "repos").await;
    c.cancel().await.unwrap();
    assert!(is_error);
    assert!(text.contains("needs a signed-in person"), "{text}");
    assert_eq!(
        u.received_requests().await.unwrap().len(),
        1,
        "only Alice's call went out"
    );
}
