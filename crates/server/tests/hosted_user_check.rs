//! Asking the product behind a project whether a person exists before anyone
//! in a tenant is given it.

mod hosted_common;

use std::time::{Duration, Instant};

use forge_core::ProjectInput;
use forge_store::NewMember;
use hosted_common::accounts::{sign_in, site, uniq, PW};
use hosted_common::browser::Browser;
use hosted_common::{Hosted, BOOT};
use mcp_forge::hosted::home::ensure_home;
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const DB: &str = env!("CARGO_CRATE_NAME");
const ANA: &str = "ana@acme.example";

struct World {
    h: Hosted,
    t: String,
    b: Browser,
    csrf: String,
}

/// An operator's project shared with a tenant.
struct Product {
    /// The operator's project.
    id: Uuid,
    slug: String,
    /// The tenant's slug for it.
    here: String,
}

/// A server with the operator's own tenant.
async fn server(open_egress: bool) -> Option<Hosted> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let h = Hosted::start(DB, open_egress).await?;
    let mut state = h.state.clone();
    let made = ONE.lock().await;
    ensure_home(&mut state).await.unwrap();
    drop(made);
    Some(h.restart_with(state).await)
}

/// A tenant and its administrator, signed in.
async fn tenant_of(h: Hosted) -> World {
    let (t, _) = h.admin().await;
    let b = Browser::new(&h);
    let p = sign_in(&b, &format!("ann-{t}"), PW).await;
    b.follow(&p.location.expect("signed in")).await;
    let url = format!("{}/portal/api/session", site(&t));
    let (_, s) = b.api(Method::GET, &url, None, None).await;
    let csrf = s["csrf"].as_str().expect("signed in").to_owned();
    World { h, t, b, csrf }
}

async fn world(open_egress: bool) -> Option<World> {
    Some(tenant_of(server(open_egress).await?).await)
}

fn at(id: Uuid, rest: &str) -> String {
    format!("/shared-projects/{id}/user-check{rest}")
}

/// A new project of the operator's own, published.
async fn source(h: &Hosted) -> (Uuid, String) {
    let home = h.state.cfg.default_tenant.clone().unwrap();
    let ts = h.tenant_store(&home).await;
    let slug = uniq("src");
    let input = ProjectInput {
        name: slug.clone(),
        slug: Some(slug.clone()),
    };
    let id = ts.create_project(&input).await.unwrap().id;
    let tool = json!({
        "name": "ping", "description": "Ping",
        "kind": { "type": "http", "method": "GET", "base_url": "https://example.com", "path_template": "/ping" }
    });
    ts.create_tool(id, &serde_json::from_value(tool).unwrap())
        .await
        .unwrap();
    let p = format!("/shared-projects/{id}");
    let v = h
        .ok(Method::GET, &format!("{p}/preview"), Value::Null)
        .await;
    let body = json!({ "revision": v["revision"] });
    h.ok(Method::POST, &format!("{p}/publish"), body).await;
    (id, slug)
}

async fn share(h: &Hosted, t: &str, id: Uuid, name: &str) -> String {
    let here = uniq("p");
    let (s, v) = h
        .api(
            Method::POST,
            &format!("/tenants/{t}/assignments"),
            BOOT,
            json!({ "source_id": id, "version": 1, "name": name, "slug": here }),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    here
}

impl World {
    async fn api(&self, m: Method, p: &str, body: Value) -> (u16, Value) {
        let url = format!("{}/portal/api{p}", site(&self.t));
        let body = (!body.is_null()).then_some(body);
        self.b.api(m, &url, body, Some(&self.csrf)).await
    }

    /// A project of the operator's shared with this tenant as `name`.
    async fn product(&self, name: &str) -> Product {
        let (id, slug) = source(&self.h).await;
        let here = share(&self.h, &self.t, id, name).await;
        Product { id, slug, here }
    }

    /// Asks `rx` about people given `p`: the signing secret, the first time.
    async fn check(&self, p: &Product, rx: &MockServer) -> Value {
        let url = format!("{}/exists", rx.uri());
        self.h
            .ok(Method::PUT, &at(p.id, ""), json!({ "url": url }))
            .await["secret"]
            .clone()
    }

    /// A shared project whose product answers `r`.
    async fn checked(&self, name: &str, r: ResponseTemplate) -> (Product, MockServer) {
        let (p, rx) = (self.product(name).await, answering(r).await);
        self.check(&p, &rx).await;
        (p, rx)
    }

    async fn add(&self, login: &str, projects: Value) -> (u16, Value) {
        let body = json!({ "login": login, "email": ANA, "projects": projects });
        self.api(Method::POST, "/users", body).await
    }

    async fn people(&self) -> usize {
        let ts = self.h.tenant_store(&self.t).await;
        ts.list_users().await.unwrap().len() + ts.list_members().await.unwrap().len()
    }

    /// Every way to add someone with every project: what it is called and
    /// its answer.
    async fn add_all(&self, email: Value) -> Vec<(&'static str, u16, Value)> {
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
            let (s, v) = self.api(Method::POST, p, body).await;
            out.push((what, s, v));
        }
        let mut body = json!({ "role": "member", "subject": who });
        if let Some(e) = email.as_str() {
            body["email"] = json!(format!("op-{}", e.trim()));
        }
        let p = format!("/tenants/{}/members", self.t);
        let (s, v) = self.h.api(Method::POST, &p, BOOT, body).await;
        out.push(("operator", s, v));
        out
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

fn field(v: &Value) -> (&str, &str) {
    let f = &v["error"]["fields"][0];
    (
        f["field"].as_str().unwrap_or_default(),
        f["message"].as_str().unwrap_or_default(),
    )
}

#[tokio::test]
async fn request_carries_tenant_id_and_a_valid_signature() {
    let Some(w) = world(true).await else { return };
    let (p, rx) = (w.product("Order desk").await, answering(exists(true)).await);
    let secret = w.check(&p, &rx).await.as_str().unwrap().to_owned();
    let v =
        w.h.ok(
            Method::POST,
            &at(p.id, "/test"),
            json!({ "tenant": w.t, "email": format!(" {ANA} ") }),
        )
        .await;
    assert_eq!(v, json!({ "exists": true }));
    let (s, v) = w.add("ana", json!([p.here])).await;
    assert_eq!(s, 201, "{v}");
    let id = w.h.tenant_id(&w.t).await.0;
    let want = json!({ "tenant_id": id, "tenant": w.t, "project": p.slug, "email": ANA });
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
}

#[tokio::test]
async fn each_tenant_id_is_its_own() {
    let Some(a) = world(true).await else { return };
    let (p, rx) = a.checked("Order desk", exists(true)).await;
    let Some(b) = world(true).await else { return };
    let here = share(&b.h, &b.t, p.id, "Orders").await;
    let v = b.h.ok(Method::GET, &at(p.id, ""), Value::Null).await;
    assert_eq!(
        (&v["shared_with"], &v["project"]),
        (&json!(2), &json!(p.slug))
    );
    assert_eq!(a.add("ana", json!([p.here])).await.0, 201);
    assert_eq!(b.add("ana", json!([here])).await.0, 201);
    let got = asked(&rx).await;
    for (w, got) in [(&a, &got[0]), (&b, &got[1])] {
        assert_eq!(got["tenant_id"], json!(w.h.tenant_id(&w.t).await.0));
        assert_eq!(got["tenant"], json!(w.t));
    }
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
    let p = w.product("Order desk").await;
    for (what, r) in bad {
        let rx = answering(r).await;
        w.check(&p, &rx).await;
        let (s, v) = w.add("ana", json!([p.here])).await;
        assert_eq!(
            (s, &v["error"]["code"], &v["error"]["message"]),
            (
                502,
                &json!("user_check_failed"),
                &json!("Order desk couldn't be asked. Try again.")
            ),
            "{what}"
        );
        assert_eq!(asked(&rx).await.len(), 1, "{what}: no retry");
    }
    assert!(asked(&there).await.is_empty(), "the redirect was followed");
    // Nobody listening at all.
    let url = json!({ "url": "http://127.0.0.1:9/exists" });
    w.h.ok(Method::PUT, &at(p.id, ""), url).await;
    assert_eq!(w.add("ana", json!([p.here])).await.0, 502);
    assert_eq!(w.people().await, 1);
}

#[tokio::test]
async fn private_and_http_addresses_are_refused() {
    let Some(h) = server(false).await else { return };
    let (id, _) = source(&h).await;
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
        let body = json!({ "url": url });
        let (s, v) = h.api(Method::PUT, &at(id, ""), BOOT, body).await;
        assert_eq!((s, field(&v).0), (422, "url"), "{url}: {v}");
    }
    let url = json!({ "url": "https://example.com/check?k=1" });
    h.ok(Method::PUT, &at(id, ""), url).await;
}

#[tokio::test]
async fn secret_is_shown_once() {
    let Some(h) = server(true).await else { return };
    let (id, slug) = source(&h).await;
    let v = h.ok(Method::GET, &at(id, ""), Value::Null).await;
    assert_eq!(v, json!({ "url": null, "project": slug, "shared_with": 0 }));
    // Nothing to make a new secret for, or to test.
    let (t, _) = h.admin().await;
    for p in ["/secret", "/test"] {
        let body = json!({ "tenant": t, "email": ANA });
        assert_eq!(h.api(Method::POST, &at(id, p), BOOT, body).await.0, 404);
    }
    let save = |url: &'static str| h.ok(Method::PUT, leak(at(id, "")), json!({ "url": url }));
    let first = save("https://example.com/1").await["secret"].clone();
    assert!(first.as_str().unwrap().len() > 20);
    let v = save("https://example.com/2").await;
    let want = json!({ "url": "https://example.com/2", "project": slug, "shared_with": 0 });
    assert_eq!(v, want);
    assert_eq!(h.ok(Method::GET, &at(id, ""), Value::Null).await, want);
    let v = h.ok(Method::POST, &at(id, "/secret"), json!({})).await;
    let second = v["secret"].clone();
    assert_ne!(second, first);
    for _ in 0..2 {
        let (s, _) = h.api(Method::DELETE, &at(id, ""), BOOT, Value::Null).await;
        assert_eq!(s, 204);
    }
    let v = h.ok(Method::GET, &at(id, ""), Value::Null).await;
    assert_eq!(v["url"], Value::Null);
    // What was done is in the audit log, without the secrets.
    let log = h
        .ok(Method::GET, "/audit?limit=100", Value::Null)
        .await
        .to_string();
    for did in ["saved", "secret_replaced", "removed"] {
        assert!(log.contains(&format!("user_check.{did}")), "{did}");
    }
    for secret in [first, second] {
        assert!(!log.contains(secret.as_str().unwrap()));
    }
}

#[tokio::test]
async fn only_the_operator_can_see_or_change_it() {
    let Some(w) = world(true).await else { return };
    let p = w.product("Order desk").await;
    let body = json!({ "url": "https://example.com/1", "tenant": w.t, "email": ANA });
    let all = [
        (Method::GET, ""),
        (Method::PUT, ""),
        (Method::POST, "/secret"),
        (Method::POST, "/test"),
        (Method::DELETE, ""),
    ];
    // Reading needs one scope, everything else the other.
    for (scope, reads) in [("tenants:read", true), ("projects:write", false)] {
        let token = json!({ "name": uniq("tok"), "scopes": [scope] });
        let token = w.h.ok(Method::POST, "/tokens", token).await["token"].clone();
        for (m, rest) in &all {
            let body = if *m == Method::GET {
                Value::Null
            } else {
                body.clone()
            };
            let (s, v) =
                w.h.api(m.clone(), &at(p.id, rest), token.as_str().unwrap(), body)
                    .await;
            assert_eq!(s != 403, (*m == Method::GET) == reads, "{m} {rest}: {v}");
        }
    }
    w.h.ok(Method::PUT, &at(p.id, ""), body.clone()).await;
    // A tenant's own copy of the project isn't one of the operator's.
    let ts = w.h.tenant_store(&w.t).await;
    let here = ts.get_project_by_slug(&p.here).await.unwrap().id;
    let (s, _) = w.h.api(Method::PUT, &at(here, ""), BOOT, body).await;
    assert_eq!(s, 404);
    // The tenant's administrator has no page, setting or hint of it.
    let (_, s) = w.api(Method::GET, "/session", Value::Null).await;
    assert!(!s.to_string().contains("user-check") && !s.to_string().contains("user_check"));
    assert_eq!(w.api(Method::GET, "/user-check", Value::Null).await.0, 404);
    let (_, all) = w.api(Method::GET, "/projects", Value::Null).await;
    assert!(!all.to_string().contains("example.com/1"));
}

#[tokio::test]
async fn answer_body_is_never_shown() {
    let Some(w) = world(true).await else { return };
    let r = ResponseTemplate::new(200).set_body_string("internal-detail-91");
    let (p, _rx) = w.checked("Order desk", r).await;
    let body = json!({ "tenant": w.t, "email": ANA });
    let v = w.h.ok(Method::POST, &at(p.id, "/test"), body).await;
    assert_eq!(v["exists"], Value::Null, "{v}");
    assert!(!v["reason"].as_str().unwrap().is_empty());
    let (_, added) = w.add("ana", json!([p.here])).await;
    assert!(!format!("{v}{added}").contains("internal-detail-91"));
}

#[tokio::test]
async fn unknown_person_is_not_added() {
    let Some(w) = world(true).await else { return };
    let (_p, rx) = w.checked("Order desk", exists(false)).await;
    for (what, s, v) in w.add_all(json!(ANA)).await {
        assert_eq!((s, field(&v).0), (422, "email"), "{what}: {v}");
        let said = field(&v).1;
        assert!(
            said.ends_with("ana@acme.example isn't in Order desk."),
            "{said}"
        );
    }
    assert_eq!(asked(&rx).await.len(), 4);
    assert_eq!(w.people().await, 1);
}

#[tokio::test]
async fn no_answer_adds_nobody() {
    let Some(w) = world(true).await else { return };
    let (_a, _rx) = w.checked("Order desk", ResponseTemplate::new(503)).await;
    let (_b, _ry) = w.checked("Billing", ResponseTemplate::new(503)).await;
    for (what, s, v) in w.add_all(json!(ANA)).await {
        assert_eq!(s, 502, "{what}: {v}");
        let want = "Billing and Order desk couldn't be asked. Try again.";
        assert_eq!(v["error"]["message"], want, "{what}");
    }
    assert_eq!(w.people().await, 1);
}

#[tokio::test]
async fn known_person_is_added() {
    let Some(w) = world(true).await else { return };
    let (_p, rx) = w.checked("Order desk", exists(true)).await;
    for (what, s, v) in w.add_all(json!(format!(" {ANA} "))).await {
        assert_eq!(s, 201, "{what}: {v}");
    }
    assert_eq!(asked(&rx).await.len(), 4);
    let (_, users) = w.api(Method::GET, "/users", Value::Null).await;
    assert_eq!(users[0]["email"], ANA);
    let (_, members) = w.api(Method::GET, "/members", Value::Null).await;
    let has = |m: &&Value| m["login"].as_str().is_some_and(|l| l.contains("-adm"));
    let admin = members.as_array().unwrap().iter().find(has).unwrap();
    assert_eq!(admin["contact_email"], ANA);
    assert_eq!(admin["email"], Value::Null, "not one to sign in with");
}

#[tokio::test]
async fn a_no_wins_over_no_answer() {
    let Some(w) = world(true).await else { return };
    let (a, _ra) = w.checked("Order desk", ResponseTemplate::new(500)).await;
    let (b, _rb) = w.checked("Billing", exists(false)).await;
    let (s, v) = w.add("ana", json!([a.here, b.here])).await;
    let want = ("email", "ana@acme.example isn't in Billing.");
    assert_eq!((s, field(&v)), (422, want), "{v}");
    // Every one that said no is named.
    let rx = answering(exists(false)).await;
    w.check(&a, &rx).await;
    let (_, v) = w.add("ana", json!([a.here, b.here])).await;
    let want = "ana@acme.example isn't in Billing or Order desk.";
    assert_eq!(field(&v).1, want);
}

#[tokio::test]
async fn projects_are_asked_together() {
    let Some(w) = world(true).await else { return };
    let slow = || exists(true).set_delay(Duration::from_secs(2));
    let mut kept = vec![];
    for name in ["One", "Two", "Three"] {
        kept.push(w.checked(name, slow()).await);
    }
    let start = Instant::now();
    let (s, v) = w.add("ana", Value::Null).await;
    assert_eq!(s, 201, "{v}");
    let took = start.elapsed();
    assert!(took < Duration::from_secs(5), "one after another: {took:?}");
    for (_, rx) in &kept {
        assert_eq!(asked(rx).await.len(), 1);
    }
}

#[tokio::test]
async fn projects_without_the_check_are_not_asked() {
    let Some(w) = world(true).await else { return };
    let (p, rx) = w.checked("Order desk", exists(false)).await;
    let plain = w.product("Status").await;
    let ts = w.h.tenant_store(&w.t).await;
    let own = ProjectInput {
        name: "Notes".into(),
        slug: Some("notes".into()),
    };
    ts.create_project(&own).await.unwrap();
    let (s, v) = w.add("ana", json!([plain.here, "notes"])).await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(w.add("bob", json!([])).await.0, 201);
    assert!(asked(&rx).await.is_empty());
    assert_eq!(w.add("cat", json!([p.here])).await.0, 422);
    // Turned off, nobody is asked about.
    w.h.api(Method::DELETE, &at(p.id, ""), BOOT, Value::Null)
        .await;
    assert_eq!(w.add("cat", json!([p.here])).await.0, 201);
    assert_eq!(asked(&rx).await.len(), 1);
}

#[tokio::test]
async fn giving_a_project_later_asks() {
    let Some(w) = world(true).await else { return };
    let (a, ra) = w.checked("Order desk", exists(true)).await;
    let (b, rb) = w.checked("Billing", exists(false)).await;
    let (_, u) = w.add("ana", json!([a.here])).await;
    let user = format!("/users/{}", u["id"].as_str().unwrap());
    let body = json!({ "email": "m@acme.example", "role": "member", "projects": [a.here] });
    let (_, m) = w.api(Method::POST, "/members", body).await;
    let member = format!("/members/{}", m["id"].as_str().unwrap());
    assert_eq!(asked(&ra).await.len(), 2);
    let more = json!({ "projects": [a.here, b.here] });
    let every = json!({ "projects": null });
    for (p, who) in [(&user, ANA), (&member, "m@acme.example")] {
        for body in [&more, &every] {
            let (s, v) = w.api(Method::PATCH, p, body.clone()).await;
            let want = format!("{who} isn't in Billing.");
            assert_eq!((s, field(&v)), (422, ("email", &*want)), "{v}");
        }
    }
    let at = format!("/tenants/{}{member}", w.t);
    let (s, _) = w.h.api(Method::PATCH, &at, BOOT, more.clone()).await;
    assert_eq!(s, 422);
    let last = asked(&rb).await.pop().unwrap();
    assert_eq!(last["email"], "m@acme.example");
    // Nothing changed, and only the added project was asked.
    let (_, users) = w.api(Method::GET, "/users", Value::Null).await;
    assert_eq!(users[0]["projects"], json!([a.here]));
    assert_eq!(asked(&ra).await.len(), 2);
    let yes = answering(exists(true)).await;
    w.check(&b, &yes).await;
    let (s, v) = w.api(Method::PATCH, &user, more).await;
    assert_eq!((s, &v["projects"]), (200, &json!([a.here, b.here])), "{v}");
}

#[tokio::test]
async fn making_an_admin_asks_the_gained_projects() {
    let Some(w) = world(true).await else { return };
    let (a, ra) = w.checked("Order desk", exists(true)).await;
    let (_b, _rb) = w.checked("Billing", exists(false)).await;
    let body = json!({ "email": ANA, "role": "member", "projects": [a.here] });
    let (s, m) = w.api(Method::POST, "/members", body).await;
    assert_eq!(s, 201, "{m}");
    let p = format!("/members/{}", m["id"].as_str().unwrap());
    let (s, v) = w.api(Method::PATCH, &p, json!({ "role": "admin" })).await;
    assert_eq!((s, field(&v).0), (422, "email"), "{v}");
    assert_eq!(asked(&ra).await.len(), 1);
    let ts = w.h.tenant_store(&w.t).await;
    let id = m["id"].as_str().unwrap().parse().unwrap();
    assert!(ts.get_member(id).await.unwrap().role == forge_core::MemberRole::Member);
}

#[tokio::test]
async fn changed_email_asks_all_their_projects() {
    let Some(w) = world(true).await else { return };
    let (a, ra) = w.checked("Order desk", exists(true)).await;
    let (_b, rb) = w.checked("Billing", exists(false)).await;
    let (_, u) = w.add("ana", json!([a.here])).await;
    let p = format!("/users/{}", u["id"].as_str().unwrap());
    let edit = |body: Value| w.api(Method::PATCH, &p, body);
    // The same one again, with spaces, isn't a change.
    let same = json!({ "email": format!(" {ANA} "), "display_name": "Ana" });
    assert_eq!(edit(same).await.0, 200);
    assert_eq!(asked(&ra).await.len(), 1);
    let (s, v) = edit(json!({ "email": "a2@acme.example" })).await;
    assert_eq!((s, &v["email"]), (200, &json!("a2@acme.example")), "{v}");
    assert_eq!(asked(&ra).await[1]["email"], "a2@acme.example");
    assert!(asked(&rb).await.is_empty(), "they don't have that one");
    let no = answering(exists(false)).await;
    w.check(&a, &no).await;
    assert_eq!(edit(json!({ "email": "a3@acme.example" })).await.0, 422);
    // It can't be taken away.
    assert_eq!(edit(json!({ "email": "" })).await.0, 422);
}

#[tokio::test]
async fn taking_a_project_away_asks_nobody() {
    let Some(w) = world(true).await else { return };
    let (a, ra) = w.checked("Order desk", exists(true)).await;
    let (_, u) = w.add("ana", Value::Null).await;
    let p = format!("/users/{}", u["id"].as_str().unwrap());
    let no = answering(exists(false)).await;
    w.check(&a, &no).await;
    for body in [json!({ "display_name": "Ana" }), json!({ "projects": [] })] {
        assert_eq!(w.api(Method::PATCH, &p, body).await.0, 200);
    }
    assert_eq!(asked(&ra).await.len(), 1);
    assert!(asked(&no).await.is_empty());
}

#[tokio::test]
async fn person_without_an_email_needs_one() {
    let Some(w) = world(true).await else { return };
    let (a, rx) = w.checked("Order desk", exists(true)).await;
    // From before emails were asked for, with no projects.
    let ts = w.h.tenant_store(&w.t).await;
    let new = forge_store::NewTenantUser {
        login: uniq("old"),
        display_name: String::new(),
        projects: Some(vec![]),
        contact_email: None,
    };
    let user = ts.add_user(&new, "t").await.unwrap().id;
    let new = NewMember {
        email: None,
        subject: Some(uniq("sub")),
        role: forge_core::MemberRole::Member,
        projects: Some(vec![]),
    };
    let member = ts.add_member(&new, "t").await.unwrap().id;
    let give = json!({ "projects": [a.here] });
    let want = ("email", "Order desk needs an email for this person.");
    for p in [format!("/users/{user}"), format!("/members/{member}")] {
        let (s, v) = w.api(Method::PATCH, &p, give.clone()).await;
        assert_eq!((s, field(&v)), (422, want), "{p}: {v}");
    }
    assert!(asked(&rx).await.is_empty());
    // A user can be given one at the same time.
    let both = json!({ "projects": [a.here], "email": ANA });
    let (s, v) = w.api(Method::PATCH, &format!("/users/{user}"), both).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(asked(&rx).await.len(), 1);
}

#[tokio::test]
async fn local_problems_come_first() {
    let Some(w) = world(true).await else { return };
    let (_p, rx) = w.checked("Order desk", exists(true)).await;
    for bad in [Value::Null, json!("  "), json!("ana"), json!("a b@c.co")] {
        for (what, s, v) in w.add_all(bad.clone()).await {
            assert_eq!((s, field(&v).0), (422, "email"), "{what} {bad}: {v}");
        }
    }
    assert!(asked(&rx).await.is_empty());
    let (_, u) = w.add("ana", Value::Null).await;
    let taken = uniq("sub");
    let body = json!({ "email": "m@acme.example", "role": "member", "subject": taken });
    assert_eq!(w.api(Method::POST, "/members", body).await.0, 201);
    let before = (asked(&rx).await.len(), w.people().await);
    let long = "x".repeat(300);
    let user = format!("/users/{}", u["id"].as_str().unwrap());
    let (post, patch) = (Method::POST, Method::PATCH);
    for (m, p, body, want) in [
        (
            &post,
            "/users",
            json!({ "login": "ANA", "email": ANA }),
            409,
        ),
        (
            &post,
            "/users",
            json!({ "login": "b", "email": ANA, "display_name": long }),
            422,
        ),
        (
            &post,
            "/users",
            json!({ "login": "b", "email": ANA, "projects": ["nope"] }),
            422,
        ),
        (
            &patch,
            &user,
            json!({ "email": "n@acme.example", "display_name": long }),
            422,
        ),
        (
            &post,
            "/members/invite-admin",
            json!({ "login": "ana", "email": ANA }),
            409,
        ),
        (
            &post,
            "/members",
            json!({ "email": "m@acme.example", "role": "member" }),
            409,
        ),
        (
            &post,
            "/members",
            json!({ "email": "n@acme.example", "role": "member", "subject": taken }),
            409,
        ),
        (
            &post,
            "/members",
            json!({ "email": "n@acme.example", "role": "member", "subject": long }),
            422,
        ),
    ] {
        let (s, v) = w.api(m.clone(), p, body.clone()).await;
        assert_eq!(s, want, "{p} {body}: {v}");
    }
    assert_eq!((asked(&rx).await.len(), w.people().await), before);
}

#[tokio::test]
async fn first_admin_and_embed_links_are_not_asked() {
    let Some(w) = world(true).await else { return };
    let (_p, rx) = w.checked("Order desk", exists(false)).await;
    let t = uniq("t");
    for bad in [
        json!({ "admin_login": "ann" }),
        json!({ "admin_login": "ann", "admin_email": "nope" }),
        json!({ "admin_email": ANA }),
    ] {
        let mut body = json!({ "slug": t, "name": "Acme" });
        let more = bad.as_object().unwrap().clone();
        body.as_object_mut().unwrap().extend(more);
        let (s, v) = w.h.api(Method::POST, "/tenants", BOOT, body).await;
        assert_eq!(s, 422, "{v}");
        assert!(field(&v).0.starts_with("admin_"), "{v}");
    }
    let body = json!({ "slug": t, "name": "Acme", "admin_login": "ann", "admin_email": ANA });
    let v = w.h.ok(Method::POST, "/tenants", body).await;
    assert!(v["invite"]["url"].is_string());
    let m = w.h.tenant_store(&t).await.list_members().await.unwrap();
    assert_eq!(m[0].contact_email.as_deref(), Some(ANA));
    assert_eq!(m[0].email, None);
    let body = json!({ "subject": uniq("sub"), "email": "e@acme.example", "role": "member" });
    let p = format!("/tenants/{}/embed-sessions", w.t);
    let (s, v) = w.h.api(Method::POST, &p, BOOT, body).await;
    assert!(s < 300, "{s} {v}");
    assert!(asked(&rx).await.is_empty());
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
