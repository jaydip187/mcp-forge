//! Asking a tenant's own system whether a person exists before adding them.

mod hosted_common;

use std::time::Duration;

use hosted_common::accounts::{sign_in, site, uniq, PW};
use hosted_common::browser::Browser;
use hosted_common::{Hosted, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const DB: &str = env!("CARGO_CRATE_NAME");

struct World {
    h: Hosted,
    t: String,
    b: Browser,
    csrf: String,
}

async fn enter(b: &Browser, login: &str) {
    let p = sign_in(b, login, PW).await;
    b.follow(&p.location.expect("signed in")).await;
}

/// A tenant and its administrator, signed in.
async fn world(open_egress: bool) -> Option<World> {
    let h = Hosted::start(DB, open_egress).await?;
    let (t, _) = h.admin().await;
    let b = Browser::new(&h);
    enter(&b, &format!("ann-{t}")).await;
    let url = format!("{}/portal/api/session", site(&t));
    let (_, s) = b.api(Method::GET, &url, None, None).await;
    let csrf = s["csrf"].as_str().expect("signed in").to_owned();
    Some(World { h, t, b, csrf })
}

impl World {
    async fn api(&self, m: Method, p: &str, body: Value) -> (u16, Value) {
        let url = format!("{}/portal/api{p}", site(&self.t));
        let body = (!body.is_null()).then_some(body);
        self.b.api(m, &url, body, Some(&self.csrf)).await
    }

    /// Saves `rx` as the check: its signing secret.
    async fn check_with(&self, rx: &MockServer) -> String {
        let ts = self.h.tenant_store(&self.t).await;
        ts.delete_user_check().await.unwrap();
        let url = format!("{}/exists", rx.uri());
        let (s, v) = self
            .api(Method::PUT, "/user-check", json!({ "url": url }))
            .await;
        assert_eq!(s, 200, "{v}");
        v["secret"].as_str().unwrap().to_owned()
    }

    async fn add(&self, login: &str, email: &str) -> (u16, Value) {
        self.api(
            Method::POST,
            "/users",
            json!({ "login": login, "email": email }),
        )
        .await
    }

    async fn logins(&self) -> Vec<String> {
        let ts = self.h.tenant_store(&self.t).await;
        let users = ts.list_users().await.unwrap();
        users.into_iter().map(|u| u.login).collect()
    }
}

async fn answering(r: ResponseTemplate) -> MockServer {
    let rx = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/exists"))
        .respond_with(r)
        .mount(&rx)
        .await;
    rx
}

fn exists(v: bool) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "exists": v }))
}

async fn asked(rx: &MockServer) -> Vec<Value> {
    let all = rx.received_requests().await.unwrap();
    all.iter().map(|r| r.body_json().unwrap()).collect()
}

const GONE: &str = "Your system couldn't be asked. Try again.";

#[tokio::test]
async fn request_carries_tenant_id_and_a_valid_signature() {
    let Some(w) = world(true).await else { return };
    let rx = answering(exists(true)).await;
    let secret = w.check_with(&rx).await;
    let (s, v) = w
        .api(
            Method::POST,
            "/user-check/test",
            json!({ "email": " ana@acme.example " }),
        )
        .await;
    assert_eq!((s, &v["exists"]), (200, &json!(true)), "{v}");
    let (s, v) = w.add("ana", "ana@acme.example").await;
    assert_eq!(s, 201, "{v}");
    let id = w.h.tenant_id(&w.t).await.0;
    let want = json!({ "tenant_id": id, "tenant": w.t, "email": "ana@acme.example" });
    assert_eq!(asked(&rx).await, [want.clone(), want]);
    for r in rx.received_requests().await.unwrap() {
        let sig = r.headers["x-forge-signature"].to_str().unwrap();
        let t = sig[2..].split(',').next().unwrap().parse().unwrap();
        let body = std::str::from_utf8(&r.body).unwrap();
        assert_eq!(
            sig,
            forge_hosted::webhooks::sign(secret.as_bytes(), t, body)
        );
    }
    // Another tenant with the same system names itself.
    let Some(other) = world(true).await else {
        return;
    };
    other.check_with(&rx).await;
    assert_eq!(other.add("ana", "ana@acme.example").await.0, 201);
    let last = asked(&rx).await.pop().unwrap();
    assert_eq!(last["tenant_id"], json!(other.h.tenant_id(&other.t).await));
}

#[tokio::test]
async fn only_a_clear_answer_counts() {
    let Some(w) = world(true).await else { return };
    let ok = json!({ "exists": true });
    let big = json!({ "exists": true, "pad": "x".repeat(17 * 1024) });
    let there = answering(exists(true)).await;
    let bad = [
        (
            "redirect",
            ResponseTemplate::new(307)
                .insert_header("location", &*format!("{}/exists", there.uri())),
        ),
        ("500", ResponseTemplate::new(500).set_body_json(&ok)),
        ("201", ResponseTemplate::new(201).set_body_json(&ok)),
        ("404", ResponseTemplate::new(404)),
        ("text", ResponseTemplate::new(200).set_body_string("yes")),
        (
            "a string",
            ResponseTemplate::new(200).set_body_json(json!({ "exists": "true" })),
        ),
        (
            "nothing",
            ResponseTemplate::new(200).set_body_json(json!({})),
        ),
        ("too large", ResponseTemplate::new(200).set_body_json(big)),
        ("slow", exists(true).set_delay(Duration::from_secs(8))),
    ];
    for (what, r) in bad {
        let rx = answering(r).await;
        w.check_with(&rx).await;
        let (s, v) = w.add("ana", "ana@acme.example").await;
        assert_eq!((s, &v["error"]["message"]), (502, &json!(GONE)), "{what}");
        assert_eq!(asked(&rx).await.len(), 1, "{what}: no retry");
    }
    assert!(asked(&there).await.is_empty(), "the redirect was followed");
    // Nobody listening at all.
    let url = "http://127.0.0.1:9/exists";
    let (s, _) = w
        .api(Method::PUT, "/user-check", json!({ "url": url }))
        .await;
    assert_eq!(s, 200);
    assert_eq!(w.add("ana", "ana@acme.example").await.0, 502);
    assert!(w.logins().await.is_empty());
}

#[tokio::test]
async fn private_and_http_addresses_are_refused() {
    let Some(w) = world(false).await else { return };
    for url in [
        "https://127.0.0.1/check",
        "https://10.0.0.8/check",
        "https://[::1]/check",
        "http://example.com/check",
        "ftp://example.com/check",
        "https://user:pw@example.com/check",
        "example.com",
        "",
    ] {
        let (s, v) = w
            .api(Method::PUT, "/user-check", json!({ "url": url }))
            .await;
        assert_eq!(s, 422, "{url}: {v}");
        assert_eq!(v["error"]["fields"][0]["field"], "url", "{url}: {v}");
    }
    let (s, v) = w
        .api(
            Method::PUT,
            "/user-check",
            json!({ "url": "https://example.com/check?k=1" }),
        )
        .await;
    assert_eq!(s, 200, "{v}");
}

#[tokio::test]
async fn secret_is_shown_once() {
    let Some(w) = world(true).await else { return };
    let (_, v) = w.api(Method::GET, "/user-check", Value::Null).await;
    let id = w.h.tenant_id(&w.t).await.0;
    assert_eq!(v, json!({ "url": null, "tenant_id": id }));
    let (_, s) = w.api(Method::GET, "/session", Value::Null).await;
    assert_eq!(s["user_check_missing"], true);
    assert!(s["pages"]
        .as_array()
        .unwrap()
        .contains(&json!("user-check")));
    // Nothing to make a new secret for, or to test.
    for p in ["/user-check/secret", "/user-check/test"] {
        let (s, _) = w.api(Method::POST, p, json!({ "email": "a@b.co" })).await;
        assert_eq!(s, 404, "{p}");
    }

    let rx = answering(exists(true)).await;
    let first = w.check_with(&rx).await;
    let (_, s) = w.api(Method::GET, "/session", Value::Null).await;
    assert_eq!(s["user_check_missing"], false);
    let url = format!("{}/exists?v=2", rx.uri());
    let (_, v) = w
        .api(Method::PUT, "/user-check", json!({ "url": url }))
        .await;
    assert_eq!(v, json!({ "url": url, "tenant_id": id }));
    let (_, v) = w.api(Method::GET, "/user-check", Value::Null).await;
    assert_eq!(v, json!({ "url": url, "tenant_id": id }));
    let (s, v) = w.api(Method::POST, "/user-check/secret", Value::Null).await;
    assert_eq!(s, 200, "{v}");
    assert_ne!(v["secret"], json!(first));

    let (s, _) = w.api(Method::DELETE, "/user-check", Value::Null).await;
    assert_eq!(s, 204);
    let (_, s) = w.api(Method::GET, "/session", Value::Null).await;
    assert_eq!(s["user_check_missing"], true);
    // What was done is in the audit log, without the secret.
    let log =
        w.h.ok(Method::GET, "/audit?limit=100", Value::Null)
            .await
            .to_string();
    assert!(log.contains("user-check"), "{log}");
    assert!(!log.contains(&first));
}

#[tokio::test]
async fn members_cannot_see_or_change_it() {
    let Some(w) = world(true).await else { return };
    let login = uniq("bob");
    w.h.person(&w.t, &login, Some(PW)).await;
    let b = Browser::new(&w.h);
    enter(&b, &login).await;
    let api = format!("{}/portal/api", site(&w.t));
    let (_, s) = b
        .api(Method::GET, &format!("{api}/session"), None, None)
        .await;
    assert_eq!(s["user_check_missing"], false, "{s}");
    assert!(!s["pages"]
        .as_array()
        .unwrap()
        .contains(&json!("user-check")));
    let csrf = s["csrf"].as_str().unwrap();
    for (m, p) in [
        (Method::GET, "/user-check"),
        (Method::PUT, "/user-check"),
        (Method::DELETE, "/user-check"),
        (Method::POST, "/user-check/secret"),
        (Method::POST, "/user-check/test"),
    ] {
        let body = (m != Method::GET && m != Method::DELETE)
            .then(|| json!({ "url": "https://example.com", "email": "a@b.co" }));
        let (s, _) = b
            .api(m.clone(), &format!("{api}{p}"), body.clone(), Some(csrf))
            .await;
        assert_eq!(s, 403, "{m} {p}");
        if m != Method::GET {
            // An administrator's own page still needs the token.
            let (s, _) = w.b.api(m.clone(), &format!("{api}{p}"), body, None).await;
            assert_eq!(s, 403, "{m} {p} without a token");
        }
    }
}

#[tokio::test]
async fn answer_body_is_never_shown() {
    let Some(w) = world(true).await else { return };
    let rx = answering(ResponseTemplate::new(200).set_body_string("internal-detail-91")).await;
    w.check_with(&rx).await;
    let (s, v) = w
        .api(
            Method::POST,
            "/user-check/test",
            json!({ "email": "a@b.co" }),
        )
        .await;
    assert_eq!((s, &v["exists"]), (200, &Value::Null), "{v}");
    assert!(!v["reason"].as_str().unwrap().is_empty());
    let (_, added) = w.add("ana", "a@b.co").await;
    assert!(!format!("{v}{added}").contains("internal-detail-91"));
}

/// Every way to add someone who is checked: what it's called and its answer
/// for `email`.
async fn add_all(w: &World, email: Value) -> Vec<(&'static str, u16, Value)> {
    let who = uniq("p");
    let mut out = vec![];
    for (what, p, mut body) in [
        ("user", "/users", json!({ "login": who })),
        (
            "admin",
            "/members/invite-admin",
            json!({ "login": format!("{who}-adm") }),
        ),
        ("member", "/members", json!({ "role": "member" })),
    ] {
        if !email.is_null() {
            body["email"] = email.clone();
        }
        let (s, v) = w.api(Method::POST, p, body).await;
        out.push((what, s, v));
    }
    let mut body = json!({ "role": "member", "subject": who });
    if let Some(e) = email.as_str() {
        body["email"] = json!(format!("op-{}", e.trim()));
    }
    let p = format!("/tenants/{}/members", w.t);
    let (s, v) = w.h.api(Method::POST, &p, BOOT, body).await;
    out.push(("operator", s, v));
    out
}

async fn people(w: &World) -> usize {
    let ts = w.h.tenant_store(&w.t).await;
    ts.list_users().await.unwrap().len() + ts.list_members().await.unwrap().len()
}

#[tokio::test]
async fn unknown_person_is_not_added() {
    let Some(w) = world(true).await else { return };
    let before = people(&w).await;
    let rx = answering(exists(false)).await;
    w.check_with(&rx).await;
    for (what, s, v) in add_all(&w, json!("ana@acme.example")).await {
        assert_eq!(s, 422, "{what}: {v}");
        let f = &v["error"]["fields"][0];
        assert_eq!(f["field"], "email", "{what}: {v}");
        let said = f["message"].as_str().unwrap();
        assert!(
            said.ends_with("ana@acme.example isn't in your system."),
            "{what}: {said}"
        );
    }
    assert_eq!(asked(&rx).await.len(), 4);
    assert_eq!(people(&w).await, before);
}

#[tokio::test]
async fn no_answer_adds_nobody() {
    let Some(w) = world(true).await else { return };
    let rx = answering(ResponseTemplate::new(503)).await;
    w.check_with(&rx).await;
    let before = people(&w).await;
    for (what, s, v) in add_all(&w, json!("ana@acme.example")).await {
        assert_eq!(
            (s, &v["error"]["message"]),
            (502, &json!(GONE)),
            "{what}: {v}"
        );
    }
    assert_eq!(people(&w).await, before);
}

#[tokio::test]
async fn known_person_is_added() {
    let Some(w) = world(true).await else { return };
    let rx = answering(exists(true)).await;
    w.check_with(&rx).await;
    for (what, s, v) in add_all(&w, json!(" ana@acme.example ")).await {
        assert_eq!(s, 201, "{what}: {v}");
    }
    let (_, users) = w.api(Method::GET, "/users", Value::Null).await;
    assert_eq!(users[0]["email"], "ana@acme.example");
    let (_, members) = w.api(Method::GET, "/members", Value::Null).await;
    let admin = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m["login"]
                .as_str()
                .is_some_and(|l| l.contains("-adm-") || l.ends_with("-adm"))
        })
        .unwrap();
    assert_eq!(admin["contact_email"], "ana@acme.example");
    assert_eq!(admin["email"], Value::Null, "not one to sign in with");
    // The operator sees which tenants check.
    let list = w.h.ok(Method::GET, "/tenants?limit=100", Value::Null).await;
    let row = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["slug"] == json!(w.t))
        .unwrap();
    assert_eq!(row["user_check"], true);
}

#[tokio::test]
async fn without_a_check_people_are_added() {
    let Some(w) = world(true).await else { return };
    for (what, s, v) in add_all(&w, json!("ana@acme.example")).await {
        assert_eq!(s, 201, "{what}: {v}");
    }
    let list = w.h.ok(Method::GET, "/tenants?limit=100", Value::Null).await;
    let items = list["items"].as_array().unwrap();
    let row = items.iter().find(|x| x["slug"] == json!(w.t)).unwrap();
    assert_eq!(row["user_check"], false);
}

#[tokio::test]
async fn email_is_required_everywhere() {
    let Some(w) = world(true).await else { return };
    let rx = answering(exists(true)).await;
    w.check_with(&rx).await;
    let before = people(&w).await;
    for bad in [Value::Null, json!("  "), json!("ana"), json!("a b@c.co")] {
        for (what, s, v) in add_all(&w, bad.clone()).await {
            assert_eq!(s, 422, "{what} {bad}: {v}");
            assert_eq!(
                v["error"]["fields"][0]["field"], "email",
                "{what} {bad}: {v}"
            );
        }
    }
    assert!(asked(&rx).await.is_empty());
    assert_eq!(people(&w).await, before);
}

#[tokio::test]
async fn taken_username_is_reported_without_asking() {
    let Some(w) = world(true).await else { return };
    let rx = answering(exists(true)).await;
    w.check_with(&rx).await;
    assert_eq!(w.add("ana", "ana@acme.example").await.0, 201);
    let (s, v) = w.add("ANA", "ana@acme.example").await;
    assert_eq!(s, 409, "{v}");
    let body = json!({ "login": "ana", "email": "ana@acme.example" });
    let (s, _) = w.api(Method::POST, "/members/invite-admin", body).await;
    assert_eq!(s, 409);
    let body = json!({ "email": "m@acme.example", "role": "member" });
    let (s, _) = w.api(Method::POST, "/members", body.clone()).await;
    assert_eq!(s, 201);
    let (s, _) = w.api(Method::POST, "/members", body).await;
    assert_eq!(s, 409);
    assert_eq!(asked(&rx).await.len(), 2, "only the two that were free");
}

#[tokio::test]
async fn first_admin_is_not_checked() {
    let Some(h) = Hosted::start(DB, true).await else {
        return;
    };
    let t = uniq("t");
    let make = |admin: Value| {
        let mut b = json!({ "slug": t, "name": "Acme" });
        b.as_object_mut()
            .unwrap()
            .extend(admin.as_object().unwrap().clone());
        b
    };
    for bad in [
        json!({ "admin_login": "ann" }),
        json!({ "admin_login": "ann", "admin_email": "nope" }),
        json!({ "admin_email": "ann@acme.example" }),
    ] {
        let (s, v) = h.api(Method::POST, "/tenants", BOOT, make(bad)).await;
        assert_eq!(s, 422, "{v}");
        let f = v["error"]["fields"][0]["field"].as_str().unwrap();
        assert!(f.starts_with("admin_"), "{v}");
    }
    let ok = make(json!({ "admin_login": "ann", "admin_email": "ann@acme.example" }));
    let v = h.ok(Method::POST, "/tenants", ok).await;
    assert!(v["invite"]["url"].is_string());
    let m = h.tenant_store(&t).await.list_members().await.unwrap();
    assert_eq!(m[0].contact_email.as_deref(), Some("ann@acme.example"));
    assert_eq!(m[0].email, None);
}

#[tokio::test]
async fn changed_email_is_checked() {
    let Some(w) = world(true).await else { return };
    // Someone from before emails were asked for.
    let old = w.h.person(&w.t, &uniq("old"), None).await.user;
    let edit = |body: Value| w.api(Method::PATCH, leak(format!("/users/{old}")), body);
    let no = answering(exists(false)).await;
    w.check_with(&no).await;
    // Their name can change without one.
    let (s, v) = edit(json!({ "display_name": "Old Timer" })).await;
    assert_eq!((s, &v["email"]), (200, &Value::Null), "{v}");
    assert!(asked(&no).await.is_empty());
    let (s, v) = edit(json!({ "email": "o@acme.example" })).await;
    assert_eq!(s, 422, "{v}");
    let yes = answering(exists(true)).await;
    w.check_with(&yes).await;
    let (s, v) = edit(json!({ "email": "o@acme.example" })).await;
    assert_eq!((s, &v["email"]), (200, &json!("o@acme.example")), "{v}");
    // The same one again, with spaces, isn't a change.
    let (s, _) = edit(json!({ "email": " o@acme.example ", "display_name": "O" })).await;
    assert_eq!(s, 200);
    assert_eq!(asked(&yes).await.len(), 1);
    // It can't be taken away.
    assert_eq!(edit(json!({ "email": "" })).await.0, 422);
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

#[tokio::test]
async fn email_stays_out_of_the_identity_token() {
    let Some(w) = world(true).await else { return };
    let bundle = json!({
        "version": 1,
        "auth_configs": [{
            "name": "who",
            "kind": { "type": "identity_assertion", "audience": "https://api.example.com" },
            "secret_ref": "env:SVC_KEY"
        }],
        "tools": [{
            "name": "list_orders", "description": "List my orders",
            "kind": { "type": "http", "method": "GET", "base_url": "https://api.example.com", "path_template": "/orders" },
            "auth": "who"
        }]
    });
    let t = &w.t;
    w.h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle.to_string() }),
    )
    .await;
    w.h.ok(
        Method::PATCH,
        &format!("/tenants/{t}/projects/shop/tools/list_orders"),
        json!({ "enabled": true }),
    )
    .await;
    let m = w.h.tenant_store(t).await.list_members().await.unwrap();
    assert!(m[0].contact_email.is_some());
    let (s, v) = w
        .api(
            Method::POST,
            "/projects/shop/tools/list_orders/sample-assertion",
            Value::Null,
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert!(v["claims"]["tenant_id"].is_string(), "{v}");
    assert!(v["claims"].get("email").is_none(), "{v}");
}
