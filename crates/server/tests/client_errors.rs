//! `POST …/client-errors`: a page that crashed in the browser.

mod hosted_common;

use std::sync::Arc;

use forge_exec_http::MapSecretResolver;
use forge_store::Store;
use hosted_common::accounts::{sign_in, site};
use hosted_common::browser::Browser;
use hosted_common::{Hosted, BASE};
use mcp_forge::login::hash_password;
use mcp_forge::{AppState, Security};
use reqwest::{Method, RequestBuilder};
use serde_json::{json, Value};
use tokio::net::TcpListener;

const PASS: &str = "correct horse battery";

fn report() -> Value {
    json!({
        "route": "/p/:id/tools",
        "version": "0.6.2",
        "error_type": "TypeError",
        "positions": ["main-Ab_12.js:12:345"],
    })
}

/// The answer's status and body, after checking that a success names a
/// reference.
async fn send(req: RequestBuilder) -> (u16, Value) {
    let r = req.send().await.unwrap();
    let status = r.status().as_u16();
    let body: Value = r.json().await.unwrap_or(Value::Null);
    if status == 200 {
        check(&body);
    }
    (status, body)
}

fn check(body: &Value) {
    let reference = body["reference"].as_str().unwrap();
    assert_eq!(reference.len(), 8, "{body}");
}

#[tokio::test]
async fn self_hosted_reports() {
    let store = Store::open_in_memory().await.unwrap();
    for (name, role) in [
        ("ada", forge_store::Role::Admin),
        ("bob", forge_store::Role::Member),
    ] {
        store
            .create_user_as(name, &hash_password(PASS), role)
            .await
            .unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api", listener.local_addr().unwrap());
    let state = AppState::new(store, Arc::new(MapSecretResolver::default()))
        .with_security(Security::default());
    tokio::spawn(mcp_forge::serve(listener, state, std::future::pending()));
    let http = reqwest::Client::new();
    let session = |name: &'static str| {
        let req = http
            .post(format!("{base}/auth/login"))
            .header("x-mcp-forge", "1")
            .json(&json!({ "username": name, "password": PASS }));
        async move {
            let r = req.send().await.unwrap();
            let c = r.headers()["set-cookie"].to_str().unwrap();
            c.split(';').next().unwrap().to_owned()
        }
    };
    let (ada, bob) = (session("ada").await, session("bob").await);
    let url = format!("{base}/client-errors");
    let post = |cookie: &str, body: &Value| {
        http.post(&url)
            .header("cookie", cookie)
            .header("x-mcp-forge", "1")
            .json(body)
    };

    let signed_out = http.post(&url).header("x-mcp-forge", "1").json(&report());
    assert_eq!(send(signed_out).await.0, 401);
    let no_header = http.post(&url).header("cookie", &ada).json(&report());
    assert_eq!(send(no_header).await.0, 403);

    assert_eq!(send(post(&ada, &report())).await.0, 200);
    let mut refused = vec![];
    for (field, value) in [
        ("route", json!("/p/ada@acme.example")),
        ("route", json!("no-slash")),
        ("version", json!("a b")),
        ("error_type", json!("can't read x")),
        ("positions", json!(["at https://x.example/?token=1"])),
        ("positions", json!(vec!["a.js:1:1"; 11])),
    ] {
        let mut r = report();
        r[field] = value;
        refused.push((r, 422));
    }
    let mut more = report();
    more["message"] = json!("private words");
    refused.push((more, 422));
    let mut large = report();
    large["route"] = json!(format!("/{}", "a".repeat(9_000)));
    refused.push((large, 413));
    for (r, status) in refused {
        let (s, body) = send(post(&ada, &r)).await;
        assert_eq!(s, status, "{body}");
        assert_eq!(body["error"]["message"], "not a dashboard crash report");
    }

    // That was nine; the refused ones count too.
    assert_eq!(send(post(&ada, &report())).await.0, 200);
    let r = post(&ada, &report()).send().await.unwrap();
    assert_eq!(r.status(), 429);
    assert!(r.headers().contains_key("retry-after"));
    // Members report too, and have their own count.
    assert_eq!(send(post(&bob, &report())).await.0, 200);
}

#[tokio::test]
async fn hosted_reports() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (t, _) = h.admin().await;
    let url = format!("{}/portal/api/client-errors", site(&t));
    let b = Browser::new(&h);
    let (s, _) = b.api(Method::POST, &url, Some(report()), None).await;
    assert_eq!(s, 401);
    let p = sign_in(&b, &format!("ann-{t}"), hosted_common::accounts::PW).await;
    assert_eq!(p.status, 303, "{}", p.body);
    b.follow(p.location.as_deref().unwrap()).await;
    let session = format!("{}/portal/api/session", site(&t));
    let (s, v) = b.api(Method::GET, &session, None, None).await;
    assert_eq!(s, 200, "{v}");
    let csrf = v["csrf"].as_str().unwrap();
    let (s, _) = b.api(Method::POST, &url, Some(report()), None).await;
    assert_eq!(s, 403);
    let (s, v) = b.api(Method::POST, &url, Some(report()), Some(csrf)).await;
    assert_eq!(s, 200, "{v}");
    check(&v);

    // The operator dashboard.
    let store = h.state.store.operator();
    store
        .create_operator("casey", &hash_password(PASS), &["tenants:read".into()])
        .await
        .unwrap();
    let post = |path: &str| {
        reqwest::Client::new()
            .post(format!("http://{}{path}", h.addr))
            .header("host", BASE)
            .header("x-mcp-forge", "1")
    };
    const URL: &str = "/operator/v1/client-errors";
    let origin = format!("https://{BASE}");
    let r = post("/operator/auth/login")
        .header("origin", &origin)
        .json(&json!({ "username": "casey", "password": PASS }))
        .send()
        .await
        .unwrap();
    let cookie = r.headers()["set-cookie"].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap();
    let signed_out = post(URL).header("origin", &origin).json(&report());
    assert_eq!(send(signed_out).await.0, 401);
    let elsewhere = post(URL).header("cookie", cookie).json(&report());
    assert_eq!(send(elsewhere).await.0, 403);
    let good = post(URL).header("cookie", cookie).header("origin", &origin);
    let (s, v) = send(good.json(&report())).await;
    assert_eq!(s, 200, "{v}");
}
