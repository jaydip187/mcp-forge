//! Tenants on their own verified domains, and the ask endpoint for
//! on-demand TLS.

mod hosted_common;

use hosted_common::browser::Browser;
use hosted_common::{Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

struct World {
    h: Hosted,
    doh: MockServer,
    t: String,
    key: String,
}

/// A tenant with project `shop` and an access key, and a DNS-over-HTTPS
/// resolver that knows no records yet.
async fn world() -> Option<World> {
    let doh = MockServer::start().await;
    let url = format!("{}/dns-query", doh.uri());
    let h = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.doh_url = Some(url)
    })
    .await?;
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    h.allow_keys(&t).await;
    let key = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/projects/shop/keys"),
            json!({ "name": "agent", "owner": h.owner(&t).await }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    Some(World { h, doh, t, key })
}

impl World {
    async fn add(&self, domain: &str) -> (u16, Value) {
        self.h
            .api(
                Method::POST,
                &format!("/tenants/{}/domains", self.t),
                hosted_common::BOOT,
                json!({ "domain": domain }),
            )
            .await
    }

    async fn verify(&self, domain: &str) -> Value {
        self.h
            .ok(
                Method::POST,
                &format!("/tenants/{}/domains/{domain}/verify", self.t),
                Value::Null,
            )
            .await
    }

    /// Publishes the TXT record the resolver answers for `domain`.
    async fn publish(&self, domain: &str, value: &str) {
        self.publish_at(&format!("_domain-verify.{domain}"), value)
            .await;
    }

    async fn publish_at(&self, name: &str, value: &str) {
        Mock::given(method("GET"))
            .and(path("/dns-query"))
            .and(query_param("name", name))
            .and(query_param("type", "TXT"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "Status": 0,
                "Answer": [
                    { "name": format!("{name}."), "type": 16, "TTL": 60, "data": "\"v=spf1 -all\"" },
                    { "name": format!("{name}."), "type": 16, "TTL": 60, "data": format!("\"{value}\"") }
                ]
            })))
            .mount(&self.doh)
            .await;
    }

    async fn served(&self, host: &str) -> u16 {
        self.h
            .http(host)
            .get(self.h.url(host, "/.well-known/oauth-authorization-server"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    async fn ask(&self, domain: &str) -> u16 {
        self.h
            .http(BASE)
            .get(self.h.url(
                "localhost",
                &format!("/internal/domains/allowed?domain={domain}"),
            ))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }
}

#[tokio::test]
async fn domain_verifies_via_doh_and_serves_tenant() {
    let Some(w) = world().await else { return };
    let d = format!("{}.acme.example", uniq("mcp"));
    let (s, added) = w.add(&d).await;
    assert_eq!(s, 201, "{added}");
    assert_eq!(added["domain"], d.as_str());
    assert_eq!(added["verified"], false);
    assert_eq!(added["txt_name"], format!("_domain-verify.{d}"));
    let token = added["verify_token"].as_str().unwrap().to_owned();
    assert!(token.len() >= 24);
    assert_eq!(added["txt_value"], format!("domain-verify={token}"));
    assert_eq!(added["cname_target"], BASE);

    // Not published yet.
    let r = w.verify(&d).await;
    assert_eq!(r["verified"], false, "{r}");
    assert!(r["last_error"].as_str().unwrap().contains("TXT"), "{r}");
    assert_eq!(w.served(&d).await, 404);

    // A record with someone else's token doesn't count.
    w.publish(&d, "domain-verify=not-yours").await;
    assert_eq!(w.verify(&d).await["verified"], false);
    w.doh.reset().await;
    w.publish(&d, &format!("domain-verify={token}")).await;
    let r = w.verify(&d).await;
    assert_eq!(r["verified"], true, "{r}");

    // The tenant is served on it: OAuth metadata names the domain, MCP works.
    let meta: Value =
        w.h.http(&d)
            .get(w.h.url(&d, "/.well-known/oauth-authorization-server"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(meta["issuer"], format!("https://{d}"));
    let c = w.h.connect_host(&d, "shop", &w.key).await;
    c.list_all_tools().await.unwrap();
    c.cancel().await.unwrap();
    // The path address keeps working.
    assert_eq!(w.served(&format!("{BASE}/t/{}", w.t)).await, 200);

    // Listed for the tenant; embed links now use the domain.
    let list =
        w.h.ok(
            Method::GET,
            &format!("/tenants/{}/domains", w.t),
            Value::Null,
        )
        .await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["verified"], true);
    let link =
        w.h.ok(
            Method::POST,
            &format!("/tenants/{}/embed-sessions", w.t),
            json!({ "subject": "s1", "email": "s1@acme.example", "role": "member" }),
        )
        .await;
    let url = url::Url::parse(link["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.host_str(), Some(d.as_str()));
    let b = Browser::with_hosts(&w.h, &[&d]);
    let landed = b.follow(url.as_str()).await;
    assert!(landed.status < 400, "{}", landed.body);
    let (s, session) = b
        .api(
            Method::GET,
            &format!("https://{d}/portal/api/session"),
            None,
            None,
        )
        .await;
    assert_eq!(s, 200, "{session}");
    assert_eq!(session["base"], "");
}

/// A domain added before the neutral record, waiting or verified.
async fn older(w: &World, verified: bool) -> (String, String) {
    let (d, token) = (format!("{}.acme.example", uniq("old")), uniq("token"));
    sqlx::query(
        "INSERT INTO tenant_domains (tenant_id, domain, verify_token, created_at, verified_at, neutral_record) \
         VALUES ($1, $2, $3, now(), CASE WHEN $4 THEN now() END, false)",
    )
    .bind(w.h.tenant_id(&w.t).await.0.to_string())
    .bind(&d)
    .bind(&token)
    .bind(verified)
    .execute(forge_store::pg_test::operator_pool(&w.h.state.store))
    .await
    .unwrap();
    (d, token)
}

#[tokio::test]
async fn older_domains_keep_their_record() {
    let Some(w) = world().await else { return };
    let (mine, token) = older(&w, false).await;
    // The new record isn't what its owner was told to publish.
    w.publish(&mine, &format!("domain-verify={token}")).await;
    let r = w.verify(&mine).await;
    assert_eq!(r["verified"], false, "{r}");
    assert_eq!(r["txt_name"], format!("_mcp-forge.{mine}"));
    assert_eq!(r["txt_value"], format!("mcp-forge-verify={token}"));
    let old = |d: &str| format!("_mcp-forge.{d}");
    w.publish_at(&old(&mine), &format!("mcp-forge-verify={token}"))
        .await;
    assert_eq!(w.verify(&mine).await["verified"], true);

    // The hourly pass asks each domain for its own record.
    let (waiting, token) = older(&w, false).await;
    w.publish_at(&old(&waiting), &format!("mcp-forge-verify={token}"))
        .await;
    let new = format!("{}.acme.example", uniq("new"));
    let added = w.add(&new).await.1;
    w.publish(&new, added["txt_value"].as_str().unwrap()).await;
    let (done, _) = older(&w, true).await;
    mcp_forge::hosted::domains::recheck(&w.h.state)
        .await
        .unwrap();
    for d in [&mine, &waiting, &new, &done] {
        assert_eq!(w.served(d).await, 200, "{d}");
    }
    // Added again, a domain gets the new record.
    let path = format!("/tenants/{}/domains/{done}", w.t);
    w.h.ok(Method::DELETE, &path, Value::Null).await;
    let again = w.add(&done).await.1;
    assert_eq!(again["txt_name"], format!("_domain-verify.{done}"));
}

#[tokio::test]
async fn unverified_domain_is_not_served() {
    let Some(w) = world().await else { return };
    let d = format!("{}.acme.example", uniq("mcp"));
    assert_eq!(w.add(&d).await.0, 201);
    assert_eq!(w.served(&d).await, 404);
    let r =
        w.h.http(&d)
            .post(w.h.url(&d, "/mcp/shop"))
            .bearer_auth(&w.key)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status().as_u16(), 404);
    // A domain nobody added isn't either.
    assert_eq!(w.served("random.example").await, 404);
}

#[tokio::test]
async fn domain_belongs_to_one_tenant() {
    let Some(w) = world().await else { return };
    let d = format!("{}.acme.example", uniq("mcp"));
    let token = w.add(&d).await.1["verify_token"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = uniq("o");
    w.h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": other, "name": other }),
    )
    .await;
    let add_other = |name: String| {
        let (w, other) = (&w, other.clone());
        async move {
            w.h.api(
                Method::POST,
                &format!("/tenants/{other}/domains"),
                hosted_common::BOOT,
                json!({ "domain": name }),
            )
            .await
        }
    };
    // An unverified claim doesn't block anyone.
    assert_eq!(add_other(d.clone()).await.0, 201);
    // Adding it again to the same tenant conflicts.
    assert_eq!(w.add(&d).await.0, 409);

    w.publish(&d, &format!("domain-verify={token}")).await;
    assert_eq!(w.verify(&d).await["verified"], true);
    // The other claim can't verify with the owner's record.
    let r =
        w.h.ok(
            Method::POST,
            &format!("/tenants/{other}/domains/{d}/verify"),
            Value::Null,
        )
        .await;
    assert_eq!(r["verified"], false, "{r}");
    // And once verified, nobody else can claim it.
    let third = uniq("x");
    w.h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": third, "name": third }),
    )
    .await;
    for name in [d.clone(), d.to_uppercase()] {
        let (s, v) =
            w.h.api(
                Method::POST,
                &format!("/tenants/{third}/domains"),
                hosted_common::BOOT,
                json!({ "domain": name }),
            )
            .await;
        assert_eq!(s, 409, "{v}");
    }
}

#[tokio::test]
async fn ask_endpoint_says_yes_only_when_verified() {
    let Some(w) = world().await else { return };
    let d = format!("{}.acme.example", uniq("mcp"));
    assert_eq!(w.ask(&d).await, 404);
    let token = w.add(&d).await.1["verify_token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(w.ask(&d).await, 404, "added but not verified");
    w.publish(&d, &format!("domain-verify={token}")).await;
    assert_eq!(w.verify(&d).await["verified"], true);
    assert_eq!(w.ask(&d).await, 200);
    assert_eq!(w.ask(&d.to_uppercase()).await, 200);
    assert_eq!(w.ask(BASE).await, 200);
    assert_eq!(w.ask(&format!("{}.{BASE}", w.t)).await, 404);
    assert_eq!(w.ask("nope.mcp.test.evil.example").await, 404);
    let r =
        w.h.http(BASE)
            .get(w.h.url("localhost", "/internal/domains/allowed"))
            .send()
            .await
            .unwrap();
    assert_eq!(r.status().as_u16(), 400);

    // Removing it stops both.
    let (s, _) =
        w.h.api(
            Method::DELETE,
            &format!("/tenants/{}/domains/{d}", w.t),
            hosted_common::BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 204);
    assert_eq!(w.ask(&d).await, 404);
    assert_eq!(w.served(&d).await, 404);
}

#[tokio::test]
async fn domain_validation() {
    let Some(w) = world().await else { return };
    for bad in [
        "localhost",
        "1.2.3.4",
        "mcp.test",
        "acme.mcp.test",
        "x.acme.mcp.test",
        "-bad.example",
        "a..b.example",
        "under_score.example",
        "with space.example",
        "https://x.example",
        "x.example:8443",
    ] {
        let (s, v) = w.add(bad).await;
        assert_eq!(s, 422, "{bad}: {v}");
    }
    let long = format!("{}.example", "a".repeat(250));
    assert_eq!(w.add(&long).await.0, 422);
    for i in 0..5 {
        assert_eq!(w.add(&format!("d{i}.{}.example", w.t)).await.0, 201);
    }
    let (s, v) = w.add(&format!("d5.{}.example", w.t)).await;
    assert_eq!(s, 409, "at most 5: {v}");
}

#[tokio::test]
async fn portal_admin_manages_domains() {
    let Some(w) = world().await else { return };
    let sign_in = |role: &'static str| {
        let w = &w;
        async move {
            let link = w
                .h
                .ok(
                    Method::POST,
                    &format!("/tenants/{}/embed-sessions", w.t),
                    json!({ "subject": uniq("s"), "email": format!("{}@x.example", uniq("e")), "role": role }),
                )
                .await;
            let b = Browser::new(&w.h);
            assert!(b.follow(link["url"].as_str().unwrap()).await.status < 400);
            let api = format!("https://{BASE}/t/{}/portal/api", w.t);
            let (_, s) = b
                .api(Method::GET, &format!("{api}/session"), None, None)
                .await;
            (b, s["csrf"].as_str().unwrap().to_owned(), api, s)
        }
    };
    let (a, csrf, api, session) = sign_in("admin").await;
    let (m, mcsrf, _, msession) = sign_in("member").await;
    assert!(session["pages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "domains"));
    let d = format!("{}.acme.example", uniq("mcp"));
    let (s, v) = a
        .api(
            Method::POST,
            &format!("{api}/domains"),
            Some(json!({ "domain": d })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let (s, list) = a
        .api(Method::GET, &format!("{api}/domains"), None, None)
        .await;
    assert_eq!(s, 200);
    assert_eq!(list[0]["domain"], d.as_str());
    w.publish(
        &d,
        &format!("domain-verify={}", v["verify_token"].as_str().unwrap()),
    )
    .await;
    let (s, r) = a
        .api(
            Method::POST,
            &format!("{api}/domains/{d}/verify"),
            None,
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(r["verified"], true);

    assert!(!msession["pages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "domains"));
    let (s, _) = m
        .api(Method::GET, &format!("{api}/domains"), None, None)
        .await;
    assert_eq!(s, 403);
    let (s, _) = m
        .api(
            Method::DELETE,
            &format!("{api}/domains/{d}"),
            None,
            Some(&mcsrf),
        )
        .await;
    assert_eq!(s, 403);
    let (s, _) = a
        .api(
            Method::DELETE,
            &format!("{api}/domains/{d}"),
            None,
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 204);
}

/// Signing in through the operator's IdP from a custom domain begins on
/// the base address (which holds the login cookie) and ends with a session
/// on the custom domain, at the `next` path.
#[tokio::test]
async fn sign_in_returns_to_the_custom_domain() {
    let idp = hosted_common::mock_idp::MockIdp::start().await;
    let doh = MockServer::start().await;
    let url = format!("{}/dns-query", doh.uri());
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, Some(&idp), |a| {
        a.doh_url = Some(url)
    })
    .await
    else {
        return;
    };
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let email = format!("{}@acme.test", uniq("alice"));
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": email, "role": "admin" }),
    )
    .await;
    let w = World {
        h,
        doh,
        t: t.clone(),
        key: String::new(),
    };
    let d = format!("{}.acme.example", uniq("mcp"));
    let token = w.add(&d).await.1["verify_token"]
        .as_str()
        .unwrap()
        .to_owned();
    w.publish(&d, &format!("domain-verify={token}")).await;
    assert_eq!(w.verify(&d).await["verified"], true);

    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let b = Browser::with_hosts(&w.h, &[&d]);
    let hop = b
        .get(&format!("https://{d}/auth/login?via=oidc&next=/auth/me"))
        .await;
    let to = hop.location.unwrap();
    assert!(
        to.starts_with(&format!("https://{BASE}/t/{t}/auth/login?")),
        "{to}"
    );
    let page = b.follow(&to).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(page.url.host_str(), Some(d.as_str()));
    assert_eq!(page.url.path(), "/auth/me");
    let set = b.set_cookies.lock().unwrap().clone();
    assert!(!set.iter().any(|c| c.contains("Domain=")), "{set:?}");
    // Browsers drop a `__Host-` cookie without exactly these.
    let value = b.cookie(&d, "__Host-forge_session").unwrap();
    let whole = format!("__Host-forge_session={value}; Path=/; HttpOnly; Secure; SameSite=Lax");
    assert!(set.contains(&whole), "{set:?}");
    // The same person is in another tenant too, on its own domain: this
    // session is worth nothing there.
    let t2 = uniq("t");
    w.h.ok(Method::POST, "/tenants", json!({ "slug": t2, "name": t2 }))
        .await;
    w.h.ok(
        Method::POST,
        &format!("/tenants/{t2}/members"),
        json!({ "email": email, "role": "admin" }),
    )
    .await;
    let d2 = w.h.domain(&t2).await;
    let x = Browser::with_hosts(&w.h, &[&d, &d2]);
    for (host, want) in [(&d, 200), (&d2, 401)] {
        x.plant(host, "/", "__Host-forge_session", &value);
        let got = x.get(&format!("https://{host}/auth/me")).await;
        assert_eq!(got.status, want, "{host}: {}", got.body);
    }
    let me: Value = serde_json::from_str(&page.body).unwrap();
    assert_eq!(me["email"], json!(email));
    let (s, _) = b
        .api(
            Method::GET,
            &format!("https://{d}/portal/api/session"),
            None,
            None,
        )
        .await;
    assert_eq!(s, 200);

    // A sign-in can't be sent back to a domain the tenant doesn't hold.
    let b = Browser::new(&w.h);
    let page = b
        .follow(&format!(
            "https://{BASE}/t/{t}/auth/login?next=/auth/me&domain=evil.example"
        ))
        .await;
    assert_eq!(page.url.host_str(), Some(BASE));
}

#[tokio::test]
async fn failed_recheck_keeps_a_verified_domain() {
    let Some(w) = world().await else { return };
    let d = format!("{}.acme.example", uniq("mcp"));
    let txt = w.add(&d).await.1["txt_value"].as_str().unwrap().to_owned();
    w.publish(&d, &txt).await;
    assert_eq!(w.verify(&d).await["verified"], true);
    // The resolver breaks, then the record is taken down: checking again
    // records why but doesn't take a live domain offline (delete it for that).
    w.doh.reset().await;
    Mock::given(method("GET"))
        .and(path("/dns-query"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&w.doh)
        .await;
    let r = w.verify(&d).await;
    assert_eq!(r["verified"], true, "{r}");
    assert!(r["last_error"].is_string(), "{r}");
    w.doh.reset().await;
    w.publish(&d, "something-else").await;
    assert_eq!(w.verify(&d).await["verified"], true);
    assert_eq!(w.served(&d).await, 200);
}
