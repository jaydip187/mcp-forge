//! Signing people in to tenants: through the operator's identity provider
//! (one callback on the base domain, then a one-time handoff to the tenant
//! host) or through a one-time embed link.

mod hosted_common;

use hosted_common::browser::Browser;
use hosted_common::mock_idp::MockIdp;
use hosted_common::{Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

async fn setup() -> Option<(Hosted, MockIdp)> {
    let idp = MockIdp::start().await;
    let h = Hosted::start_oidc(env!("CARGO_CRATE_NAME"), &idp).await?;
    Some((h, idp))
}

async fn tenant(h: &Hosted) -> String {
    let slug = uniq("t");
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": slug, "name": format!("Acme {slug}") }),
    )
    .await;
    slug
}

async fn member(h: &Hosted, t: &str, body: Value) {
    h.ok(Method::POST, &format!("/tenants/{t}/members"), body)
        .await;
}

fn host(t: &str) -> String {
    format!("{t}.{BASE}")
}

#[tokio::test]
async fn oidc_sign_in_sets_a_session() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("alice"));
    member(&h, &t, json!({ "email": email, "role": "admin" })).await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let b = Browser::new(&h, &[&t]);
    let page = b
        .follow(&format!(
            "https://{}/auth/login?via=oidc&next=/auth/me",
            host(&t)
        ))
        .await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(page.url.host_str(), Some(host(&t).as_str()));
    let me: Value = serde_json::from_str(&page.body).unwrap();
    assert_eq!(me["email"], json!(email));
    assert_eq!(me["role"], "admin");

    let asked = idp.last_authorize();
    assert_eq!(
        asked["redirect_uri"],
        format!("https://{BASE}/auth/oidc/callback")
    );
    assert_eq!(asked["scope"], "openid email profile");
    let cookie = b
        .set_cookies
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.starts_with("__Host-forge_session="))
        .cloned()
        .expect("a session cookie");
    for attr in ["Path=/", "HttpOnly", "Secure", "SameSite=Lax"] {
        assert!(
            cookie.split("; ").any(|a| a == attr),
            "{attr} missing: {cookie}"
        );
    }

    // Signing out ends the session.
    let out = b
        .send(
            Method::POST,
            &format!("https://{}/auth/logout", host(&t)),
            Some(&[]),
        )
        .await;
    assert!(out.status < 400, "{}", out.body);
    assert_eq!(
        b.get(&format!("https://{}/auth/me", host(&t))).await.status,
        401
    );
}

#[tokio::test]
async fn non_member_is_refused() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    idp.sign_in_as(&uniq("bob"), Some("bob@elsewhere.test"), true);
    let b = Browser::new(&h, &[&t]);
    let page = b
        .follow(&format!(
            "https://{}/auth/login?via=oidc&next=/auth/me",
            host(&t)
        ))
        .await;
    assert_eq!(page.status, 403, "{}", page.body);
    assert!(page.body.contains("have access"), "{}", page.body);
    assert!(page.body.contains(&format!("Acme {t}")), "{}", page.body);
    assert!(b.cookie(&host(&t), "__Host-forge_session").is_none());
}

#[tokio::test]
async fn unverified_email_isnt_linked() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("mallory"));
    member(&h, &t, json!({ "email": email, "role": "admin" })).await;
    idp.sign_in_as(&uniq("sub"), Some(&email), false);
    let b = Browser::new(&h, &[&t]);
    let page = b
        .follow(&format!("https://{}/auth/login?via=oidc", host(&t)))
        .await;
    assert_eq!(page.status, 403, "{}", page.body);
}

#[tokio::test]
async fn embed_link_signs_in_once() {
    let Some((h, _idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let r = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/embed-sessions"),
            json!({ "subject": "app-user-7", "email": "carol@acme.test", "role": "member",
                    "return_to": "/auth/me" }),
        )
        .await;
    let url = r["url"].as_str().unwrap().to_owned();
    let b = Browser::new(&h, &[&t]);
    let page = b.follow(&url).await;
    assert_eq!(page.status, 200, "{}", page.body);
    let me: Value = serde_json::from_str(&page.body).unwrap();
    assert_eq!(me["role"], "member");
    assert_eq!(me["email"], "carol@acme.test");
    // The membership exists now.
    let members = h
        .ok(Method::GET, &format!("/tenants/{t}/members"), Value::Null)
        .await;
    assert_eq!(members.as_array().unwrap().len(), 1);

    let again = Browser::new(&h, &[&t]).follow(&url).await;
    assert_eq!(again.status, 400, "{}", again.body);
    assert!(
        again.body.contains("expired or was already used"),
        "{}",
        again.body
    );

    // Without a role, the person must already be a member (by subject).
    let r = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/embed-sessions"),
            json!({ "subject": "stranger" }),
        )
        .await;
    let p = Browser::new(&h, &[&t])
        .follow(r["url"].as_str().unwrap())
        .await;
    assert_eq!(p.status, 403, "{}", p.body);
}

#[tokio::test]
async fn one_time_codes_work_once() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("a"));
    member(&h, &t, json!({ "email": email, "role": "member" })).await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);

    // The callback (OIDC state) can't be replayed.
    let b = Browser::new(&h, &[&t]);
    let at_callback = b
        .follow_until(&format!("https://{}/auth/login?via=oidc", host(&t)), |u| {
            u.path() == "/auth/oidc/callback"
        })
        .await;
    let callback = at_callback.location.unwrap();
    let handoff = b.get(&callback).await;
    assert_eq!(handoff.status, 303, "{}", handoff.body);
    let replay = Browser::new(&h, &[&t]).get(&callback).await;
    assert_eq!(replay.status, 400, "{}", replay.body);

    // Nor can the handoff code.
    let handoff = handoff.location.unwrap();
    assert!(handoff.contains("/auth/handoff?code="), "{handoff}");
    let first = b.get(&handoff).await;
    assert!(first.status < 400, "{}", first.body);
    let second = Browser::new(&h, &[&t]).get(&handoff).await;
    assert_eq!(second.status, 400, "{}", second.body);
}

#[tokio::test]
async fn return_to_only_same_host_paths() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("a"));
    member(&h, &t, json!({ "email": email, "role": "member" })).await;
    let sub = uniq("sub");
    for next in [
        "https://evil.com",
        "//evil.com",
        "/\\evil.com",
        "%2F%2Fevil.com",
        "/%2F/evil.com",
    ] {
        idp.sign_in_as(&sub, Some(&email), true);
        let b = Browser::new(&h, &[&t]);
        let mut u = url::Url::parse(&format!("https://{}/auth/login?via=oidc", host(&t))).unwrap();
        u.query_pairs_mut().append_pair("next", next);
        let page = b.follow(u.as_str()).await;
        assert_eq!(page.status, 200, "{next}: {}", page.body);
        assert_eq!(page.url.host_str(), Some(host(&t).as_str()), "{next}");
        // Back on the tenant's own portal.
        assert_eq!(page.url.path(), "/", "{next}");
        assert!(page.body.contains("forge-portal"), "{next}: {}", page.body);
    }
}

/// `/t/acme` is not a place inside `/t/acme-2`.
#[tokio::test]
async fn session_of_a_similar_slug_is_not_sent() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let x = tenant(&h).await;
    let x2 = format!("{x}-2");
    h.ok(Method::POST, "/tenants", json!({ "slug": x2, "name": x2 }))
        .await;
    let email = format!("{}@acme.test", uniq("a"));
    member(&h, &x, json!({ "email": email, "role": "admin" })).await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let b = Browser::new(&h, &[&x, &x2]);
    let me = |t: &str| format!("https://{BASE}/t/{t}/auth/me");
    let page = b
        .follow(&format!(
            "https://{BASE}/t/{x}/auth/login?via=oidc&next=/t/{x}/auth/me"
        ))
        .await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(b.sends_cookie(&me(&x), "forge_session"));
    assert_eq!(b.get(&me(&x2)).await.status, 401);
    assert!(!b.sends_cookie(&me(&x2), "forge_session"));
}

#[tokio::test]
async fn path_routing_session_is_tenant_bound() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let (a, other) = (tenant(&h).await, tenant(&h).await);
    let email = format!("{}@acme.test", uniq("a"));
    member(&h, &a, json!({ "email": email, "role": "admin" })).await;
    // The same person is a member of the other tenant too: a session must
    // still not carry over.
    member(&h, &other, json!({ "email": email, "role": "admin" })).await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let b = Browser::new(&h, &[&a, &other]);
    let page = b
        .follow(&format!(
            "https://{BASE}/t/{a}/auth/login?via=oidc&next=/t/{a}/auth/me"
        ))
        .await;
    assert_eq!(page.status, 200, "{}", page.body);
    let cookie = b
        .set_cookies
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.starts_with("forge_session="))
        .cloned()
        .expect("a path-routing session cookie");
    assert!(cookie.contains(&format!("Path=/t/{a}")), "{cookie}");
    let value = b.cookie(BASE, "forge_session").unwrap();

    // Sent where it doesn't belong (a client ignoring the cookie path, or
    // another host), it doesn't sign anyone in.
    let x = Browser::new(&h, &[&a, &other]);
    x.plant(BASE, "/", "forge_session", &value);
    x.plant(&host(&other), "/", "__Host-forge_session", &value);
    x.plant(&host(&a), "/", "__Host-forge_session", &value);
    assert_eq!(
        x.get(&format!("https://{BASE}/t/{other}/auth/me"))
            .await
            .status,
        401
    );
    assert_eq!(
        x.get(&format!("https://{}/auth/me", host(&other)))
            .await
            .status,
        401
    );
    assert_eq!(
        x.get(&format!("https://{BASE}/t/{a}/auth/me")).await.status,
        200
    );
}

#[tokio::test]
async fn callback_needs_the_browser_that_started() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("mallory"));
    member(&h, &t, json!({ "email": email, "role": "member" })).await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    // The attacker signs in but doesn't finish; the victim gets the link.
    let attacker = Browser::new(&h, &[&t]);
    let at_callback = attacker
        .follow_until(&format!("https://{t}.{BASE}/auth/login?via=oidc"), |u| {
            u.path() == "/auth/oidc/callback"
        })
        .await;
    let link = at_callback.location.unwrap();
    let victim = Browser::new(&h, &[&t]);
    let page = victim.follow(&link).await;
    assert_eq!(page.status, 400, "{}", page.body);
    assert!(victim
        .cookie(&format!("{t}.{BASE}"), "__Host-forge_session")
        .is_none());
    // In the browser that started it, the same kind of link works.
    let b = Browser::new(&h, &[&t]);
    let page = b
        .follow(&format!("https://{t}.{BASE}/auth/login?via=oidc"))
        .await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(b
        .cookie(&format!("{t}.{BASE}"), "__Host-forge_session")
        .is_some());
}
