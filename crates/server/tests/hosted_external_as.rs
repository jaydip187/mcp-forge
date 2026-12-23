//! Phase 6b: MCP clients may present a JWT from the operator's own
//! authorization server; it names the tenant and the person, who becomes a
//! member on first use and is carried upstream like any signed-in person.

mod hosted_common;

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use hosted_common::mock_idp::MockIdp;
use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

struct World {
    h: Hosted,
    idp: MockIdp,
    up: MockServer,
    t: String,
}

/// A tenant with `shop`, whose `list_orders` sends an identity assertion.
async fn world() -> Option<World> {
    let idp = MockIdp::start().await;
    let (iss, jwks) = (idp.issuer(), format!("{}/jwks", idp.issuer()));
    let h = Hosted::start_args(env!("CARGO_CRATE_NAME"), true, None, |a| {
        a.external_as_issuer = Some(iss);
        a.external_as_jwks_url = Some(jwks);
    })
    .await?;
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "orders": [] })))
        .mount(&up)
        .await;
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let bundle = json!({
        "version": 1,
        "auth_configs": [{ "name": "who",
            "kind": { "type": "identity_assertion", "audience": "https://api.example.com" },
            "secret_ref": "env:SVC_KEY" }],
        "tools": [{ "name": "list_orders", "description": "Orders", "auth": "who",
            "kind": { "type": "http", "method": "GET", "base_url": up.uri(), "path_template": "/orders" } }]
    })
    .to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/secrets/SVC_KEY"),
        json!({ "value": "svc-secret-1" }),
    )
    .await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}/projects/shop/tools/list_orders"),
        json!({ "enabled": true }),
    )
    .await;
    Some(World { h, idp, up, t })
}

impl World {
    fn origin(&self) -> String {
        format!("https://{BASE}/t/{}", self.t)
    }

    fn claims(&self, sub: &str) -> Value {
        let now = chrono::Utc::now().timestamp();
        json!({
            "iss": self.idp.issuer(), "sub": sub, "aud": format!("{}/mcp/shop", self.origin()),
            "tenant": self.t, "email": format!("{sub}@acme.test"),
            "iat": now, "exp": now + 300,
        })
    }

    /// The status of an MCP initialize with `bearer`, and its challenge.
    async fn status(&self, bearer: &str) -> (u16, Option<String>) {
        let host = format!("{BASE}/t/{}", self.t);
        let r = self
            .h
            .http(&host)
            .post(self.h.url(&host, "/mcp/shop"))
            .bearer_auth(bearer)
            .header("accept", "application/json, text/event-stream")
            .json(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "t", "version": "1" } } }),
            )
            .send()
            .await
            .unwrap();
        let www = r
            .headers()
            .get("www-authenticate")
            .map(|v| v.to_str().unwrap().to_owned());
        (r.status().as_u16(), www)
    }

    /// Claims of the identity assertion the upstream received last.
    async fn last_assertion(&self) -> Value {
        let reqs = self.up.received_requests().await.unwrap();
        let jwt = reqs.last().unwrap().headers["x-forge-identity"]
            .to_str()
            .unwrap()
            .to_owned();
        let p = jwt.split('.').nth(1).unwrap();
        serde_json::from_slice(&B64.decode(p).unwrap()).unwrap()
    }
}

#[tokio::test]
async fn external_jwt_calls_as_person() {
    let Some(w) = world().await else { return };
    let jwt = w.idp.mint(&w.claims("ext-alice"));
    let c = w.h.connect(&w.t, "shop", &jwt).await;
    let (is_error, text) = call(&c, "list_orders").await;
    c.cancel().await.unwrap();
    assert!(!is_error, "{text}");
    let a = w.last_assertion().await;
    // The operator's own AS is trusted: the bare subject goes upstream.
    assert_eq!(a["sub"], "ext-alice");
    assert_eq!(a["email"], "ext-alice@acme.test");
    assert_eq!(a["tenant"], w.t.as_str());

    // A member now, made on first use.
    let members =
        w.h.ok(
            Method::GET,
            &format!("/tenants/{}/members", w.t),
            Value::Null,
        )
        .await;
    let m: Vec<_> = members
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["email"] == "ext-alice@acme.test")
        .collect();
    assert_eq!(m.len(), 1, "{members}");
    assert_eq!(m[0]["role"], "member");

    // The tenant origin is an accepted audience too, and a second call
    // reuses the person and the cached key set.
    let mut claims = w.claims("ext-alice");
    claims["aud"] = json!([w.origin(), "something-else"]);
    assert_eq!(w.status(&w.idp.mint(&claims)).await.0, 200);
    let members =
        w.h.ok(
            Method::GET,
            &format!("/tenants/{}/members", w.t),
            Value::Null,
        )
        .await;
    assert_eq!(members.as_array().unwrap().len(), 1, "{members}");
    assert_eq!(w.idp.jwks_fetches(), 1);
}

#[tokio::test]
async fn external_jwt_rejections() {
    let Some(w) = world().await else { return };
    let other = uniq("t");
    w.h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": other, "name": other }),
    )
    .await;
    let now = chrono::Utc::now().timestamp();
    let tweak = |f: &dyn Fn(&mut Value)| {
        let mut c = w.claims("ext-bob");
        f(&mut c);
        w.idp.mint(&c)
    };
    let mut bad: Vec<(&str, String)> = vec![
        ("another tenant", tweak(&|c| c["tenant"] = json!(other))),
        (
            "no tenant claim",
            tweak(&|c| {
                c.as_object_mut().unwrap().remove("tenant");
            }),
        ),
        (
            "wrong aud",
            tweak(&|c| c["aud"] = json!("https://elsewhere.example/mcp/shop")),
        ),
        (
            "another project",
            tweak(&|c| c["aud"] = json!(format!("https://{BASE}/t/{}/mcp/other", w.t))),
        ),
        ("expired", tweak(&|c| c["exp"] = json!(now - 120))),
        ("not yet valid", tweak(&|c| c["nbf"] = json!(now + 600))),
        (
            "wrong issuer",
            tweak(&|c| c["iss"] = json!("https://evil.example")),
        ),
        ("no sub", tweak(&|c| c["sub"] = json!(""))),
    ];
    // alg none, unsigned.
    let none = format!(
        "{}.{}.",
        B64.encode(json!({ "alg": "none" }).to_string()),
        B64.encode(w.claims("ext-bob").to_string())
    );
    bad.push(("alg none", none));
    bad.push((
        "HS256",
        w.idp.mint_with(
            &json!({ "alg": "HS256", "kid": "test-key" }),
            &w.claims("ext-bob"),
        ),
    ));
    // A forged signature: payload swapped after signing.
    let good = w.idp.mint(&w.claims("ext-bob"));
    let mut parts: Vec<&str> = good.split('.').collect();
    let forged_payload = B64.encode(w.claims("ext-mallory").to_string());
    parts[1] = &forged_payload;
    bad.push(("bad signature", parts.join(".")));
    for (why, jwt) in &bad {
        let (s, www) = w.status(jwt).await;
        assert_eq!(s, 401, "{why}");
        assert!(
            www.as_deref()
                .is_some_and(|h| h.contains("resource_metadata=")),
            "{why}"
        );
    }
    // A JWT for this tenant isn't accepted at the other one.
    let host = format!("{BASE}/t/{other}");
    w.h.ok(
        Method::POST,
        &format!("/tenants/{other}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    let r =
        w.h.http(&host)
            .post(w.h.url(&host, "/mcp/shop"))
            .bearer_auth(w.idp.mint(&w.claims("ext-bob")))
            .header("accept", "application/json, text/event-stream")
            .json(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": { "name": "t", "version": "1" } } }),
            )
            .send()
            .await
            .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    // Nobody was made a member by a rejected token.
    let members =
        w.h.ok(
            Method::GET,
            &format!("/tenants/{}/members", w.t),
            Value::Null,
        )
        .await;
    assert_eq!(members.as_array().unwrap().len(), 0, "{members}");
    // Unknown keys refetch the key set at most once a minute.
    let before = w.idp.jwks_fetches();
    for _ in 0..3 {
        let jwt = w.idp.mint_with(
            &json!({ "alg": "ES256", "kid": "rotated" }),
            &w.claims("ext-bob"),
        );
        assert_eq!(w.status(&jwt).await.0, 401);
    }
    assert!(
        w.idp.jwks_fetches() - before <= 1,
        "{}",
        w.idp.jwks_fetches()
    );
}

#[tokio::test]
async fn metadata_lists_external_issuer() {
    let Some(w) = world().await else { return };
    let host = format!("{BASE}/t/{}", w.t);
    let m: Value =
        w.h.http(&host)
            .get(w.h.url(&host, "/.well-known/oauth-protected-resource/mcp/shop"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(
        m["authorization_servers"],
        json!([w.idp.issuer(), w.origin()]),
        "{m}"
    );
}

#[tokio::test]
async fn failing_key_set_is_not_hammered() {
    // The operator's key set is slow and broken.
    let jwks = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(ResponseTemplate::new(503).set_delay(std::time::Duration::from_millis(300)))
        .mount(&jwks)
        .await;
    let url = format!("{}/jwks", jwks.uri());
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), true, None, |a| {
        a.external_as_issuer = Some("https://idp.example".into());
        a.external_as_jwks_url = Some(url);
    })
    .await
    else {
        return;
    };
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    let host = format!("{BASE}/t/{t}");
    let send = || {
        let (h, host) = (&h, &host);
        async move {
            h.http(host)
                .post(h.url(host, "/mcp/shop"))
                .bearer_auth("a.b.c")
                .header("accept", "application/json, text/event-stream")
                .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    // Anyone can send three dot-separated parts: together and one after
    // another, they reach the key set once.
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (c, u) = (h.http(&host), h.url(&host, "/mcp/shop"));
        set.spawn(async move {
            c.post(u)
                .bearer_auth("a.b.c")
                .header("accept", "application/json, text/event-stream")
                .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        });
    }
    let together = set.join_all().await;
    assert!(together.iter().all(|s| *s == 401), "{together:?}");
    for _ in 0..4 {
        assert_eq!(send().await, 401);
    }
    assert_eq!(jwks.received_requests().await.unwrap().len(), 1);
}

/// Approved calls run while the person is a member, and not once removed
/// (their token alone would let them back in).
#[tokio::test]
async fn approved_calls_check_the_member_again() {
    let Some(w) = world().await else { return };
    w.h.ok(
        Method::PATCH,
        &format!("/tenants/{}/projects/shop/tools/list_orders", w.t),
        json!({ "require_approval": true }),
    )
    .await;
    let ts = w.h.tenant_store(&w.t).await;
    let jwt = w.idp.mint(&w.claims("ext-ann"));
    for removed in [false, true] {
        let c = w.h.connect(&w.t, "shop", &jwt).await;
        let running = tokio::spawn(async move { call(&c, "list_orders").await });
        let id = hosted_common::waiting_approval(&ts).await;
        if removed {
            let path = format!("/tenants/{}/members", w.t);
            let members = w.h.ok(Method::GET, &path, Value::Null).await;
            let m = members[0]["id"].as_str().unwrap();
            w.h.ok(Method::DELETE, &format!("{path}/{m}"), Value::Null)
                .await;
        }
        hosted_common::approve(&ts, id).await;
        let (is_error, text) = running.await.unwrap();
        assert_eq!(is_error, removed, "{text}");
        assert_eq!(text.contains("the caller lost access"), removed, "{text}");
        assert_eq!(w.up.received_requests().await.unwrap().len(), 1);
    }
}
