//! Signed operator webhooks: endpoints, the outbox and delivery.

mod hosted_common;

use chrono::{Duration, Utc};
use hosted_common::Hosted;
use mcp_forge::hosted::webhooks;
use reqwest::Method;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Deliveries are claimed from one shared outbox: one test at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// This test's deliveries among those sent (a failed test can leave rows
/// behind for the next).
async fn due(h: &Hosted, event: &str, now: chrono::DateTime<Utc>) -> Vec<Result<u16, String>> {
    webhooks::deliver_due(&h.state, now)
        .await
        .into_iter()
        .filter(|(e, _)| e == event)
        .map(|(_, r)| r)
        .collect()
}

fn hmac_hex(secret: &str, msg: &str) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    hex::encode(ring::hmac::sign(&key, msg.as_bytes()).as_ref())
}

async fn create(h: &Hosted, url: &str, events: &[&str]) -> (u16, Value) {
    h.api(
        Method::POST,
        "/webhooks",
        hosted_common::BOOT,
        json!({ "url": url, "events": events }),
    )
    .await
}

/// Webhooks carry the install's own User-Agent when it set one.
#[tokio::test]
async fn webhooks_send_the_installs_user_agent() {
    let _serial = SERIAL.lock().await;
    for (set, sent) in [
        (None, "mcp-forge-webhooks"),
        (Some("Acme-MCP/1.0"), "Acme-MCP/1.0"),
    ] {
        let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), true, None, |a| {
            a.user_agent = set.map(Into::into)
        })
        .await
        else {
            return;
        };
        let rx = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&rx)
            .await;
        let event = format!("test.ping.{}", uuid::Uuid::new_v4().simple());
        assert_eq!(create(&h, &rx.uri(), &[&event]).await.0, 201);
        webhooks::enqueue(&h.state, &event, json!({}), "key")
            .await
            .unwrap();
        assert_eq!(due(&h, &event, Utc::now()).await, [Ok(204)]);
        let got = rx.received_requests().await.unwrap();
        assert_eq!(got[0].headers["user-agent"], sent);
    }
}

#[tokio::test]
async fn delivery_retries_and_signs() {
    // The receiver is a local mock.
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let _serial = SERIAL.lock().await;
    let rx = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/hook"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(&rx)
        .await;
    Mock::given(method("POST"))
        .and(path("/hook"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&rx)
        .await;
    let event = format!("test.ping.{}", uuid::Uuid::new_v4().simple());
    let (s, w) = create(&h, &format!("{}/hook", rx.uri()), &[&event]).await;
    assert_eq!(s, 201, "{w}");
    let secret = w["secret"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("whsec_"));

    webhooks::enqueue(&h.state, &event, json!({ "n": 1 }), "key-1")
        .await
        .unwrap();
    // Queued twice under one key: delivered once.
    webhooks::enqueue(&h.state, &event, json!({ "n": 1 }), "key-1")
        .await
        .unwrap();
    let now = Utc::now();
    let first = due(&h, &event, now).await;
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].is_err(), "500 is a failure: {first:?}");
    // Not due again yet.
    assert!(due(&h, &event, now).await.is_empty());
    // After the backoff: delivered.
    let later = due(&h, &event, now + Duration::hours(1)).await;
    assert_eq!(later.len(), 1);
    assert!(later[0].is_ok(), "{later:?}");
    // Done: nothing more to send.
    assert!(due(&h, &event, now + Duration::hours(2)).await.is_empty());

    let got = rx.received_requests().await.unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].body, got[1].body, "a retry sends the same body");
    let r = &got[1];
    let body = String::from_utf8(r.body.clone()).unwrap();
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["type"], event.as_str());
    assert_eq!(v["data"], json!({ "n": 1 }));
    assert_eq!(r.headers["idempotency-key"], "key-1");
    let sig = r.headers["x-forge-signature"].to_str().unwrap();
    let (t, v1) = sig
        .strip_prefix("t=")
        .and_then(|s| s.split_once(",v1="))
        .expect("t=…,v1=…");
    assert_eq!(v1, hmac_hex(&secret, &format!("{t}.{body}")));
    let age = Utc::now().timestamp() - t.parse::<i64>().unwrap();
    assert!((0..60).contains(&age), "{age}");
}

#[tokio::test]
async fn private_webhook_url_refused() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let _serial = SERIAL.lock().await;
    for url in [
        "http://127.0.0.1:9/x",
        "http://169.254.169.254/latest",
        "ftp://example.com/x",
    ] {
        let (s, v) = create(&h, url, &["usage.hourly"]).await;
        assert_eq!(s, 422, "{url}: {v}");
    }
    // A name that resolves to loopback passes creation, but delivery
    // refuses it.
    let event = format!("test.private.{}", uuid::Uuid::new_v4().simple());
    let (s, _) = create(&h, "http://localhost:9/x", &[&event]).await;
    assert_eq!(s, 201);
    webhooks::enqueue(&h.state, &event, json!({}), "k")
        .await
        .unwrap();
    let out = due(&h, &event, Utc::now()).await;
    assert_eq!(out.len(), 1);
    let err = out[0].as_ref().unwrap_err();
    assert!(err.contains("not allowed"), "{err}");
}

#[tokio::test]
async fn secret_shown_once() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let (s, w) = create(&h, "https://billing.example.com/hook", &["usage.hourly"]).await;
    assert_eq!(s, 201);
    let secret = w["secret"].as_str().unwrap();
    let list = h.ok(Method::GET, "/webhooks", Value::Null).await;
    let text = list.to_string();
    assert!(!text.contains(secret), "{text}");
    assert!(text.contains("billing.example.com"));
    let id = w["id"].as_str().unwrap();
    // Stored wrapped, not as the secret.
    let wrapped: Vec<u8> =
        sqlx::query_scalar("SELECT secret_wrapped FROM webhook_endpoints WHERE id = $1")
            .bind(id)
            .fetch_one(forge_store::pg_test::operator_pool(&h.state.store))
            .await
            .unwrap();
    assert!(!String::from_utf8_lossy(&wrapped).contains(&secret[6..]));
    let (s, _) = h
        .api(
            Method::DELETE,
            &format!("/webhooks/{id}"),
            hosted_common::BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 204);
}

/// A receiver for `events`, and its endpoint registered.
async fn receiver(h: &Hosted, events: &[&str]) -> MockServer {
    let rx = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&rx)
        .await;
    let (s, w) = create(h, &format!("{}/in", rx.uri()), events).await;
    assert_eq!(s, 201, "{w}");
    rx
}

/// Bodies `rx` received, as JSON.
async fn bodies(rx: &MockServer) -> Vec<Value> {
    rx.received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

#[tokio::test]
async fn suspend_and_resume_send_events() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let _serial = SERIAL.lock().await;
    let rx = receiver(&h, &["tenant.suspended", "tenant.resumed"]).await;
    let slug = format!("w{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": slug, "name": slug }),
    )
    .await;
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/suspend"),
        Value::Null,
    )
    .await;
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/resume"),
        Value::Null,
    )
    .await;
    webhooks::deliver_due(&h.state, Utc::now()).await;
    let got: Vec<Value> = bodies(&rx)
        .await
        .into_iter()
        .filter(|b| b["data"]["tenant"] == slug.as_str())
        .collect();
    let types: Vec<&str> = got.iter().map(|b| b["type"].as_str().unwrap()).collect();
    assert_eq!(types.len(), 2, "{got:?}");
    assert!(
        types.contains(&"tenant.suspended") && types.contains(&"tenant.resumed"),
        "{types:?}"
    );
}

#[tokio::test]
async fn usage_hourly_sent_once_per_closed_hour() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let _serial = SERIAL.lock().await;
    let rx = receiver(&h, &["usage.hourly"]).await;
    let slug = format!("w{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": slug, "name": slug }),
        )
        .await;
    let tid = forge_core::TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let project = h
        .state
        .store
        .tenant(tid)
        .create_project(&forge_core::ProjectInput {
            name: "Shop".into(),
            slug: Some("shop".into()),
        })
        .await
        .unwrap()
        .id;
    // A call at 09:30 on a fixed day; the pass runs at 10:10, after the
    // hour closed.
    use chrono::TimeZone;
    let hour = Utc.with_ymd_and_hms(2026, 9, 14, 9, 0, 0).unwrap();
    let call = forge_core::CallEntry {
        id: uuid::Uuid::new_v4(),
        project_id: project,
        ts: hour + Duration::minutes(30),
        tool_id: None,
        tool_name: "lookup".into(),
        origin: "mcp".into(),
        client: None,
        arguments: json!({}),
        status: forge_core::CallStatus::Ok,
        duration_ms: 12,
        response_chars: 3,
        upstream_status: None,
        error: None,
        approval: None,
        api_key: None,
        parent_id: None,
        trace_id: None,
    };
    h.state
        .store
        .operator()
        .insert_calls(&[(tid, call)])
        .await
        .unwrap();
    let at = hour + Duration::minutes(70);
    // While the hour is open (09:50) and just after it (10:02, late calls
    // may still arrive): nothing announced.
    mcp_forge::hosted::jobs::usage_pass(&h.state, hour + Duration::minutes(50)).await;
    mcp_forge::hosted::jobs::usage_pass(&h.state, hour + Duration::minutes(62)).await;
    webhooks::deliver_due(&h.state, Utc::now()).await;
    let mine = |all: Vec<Value>| -> Vec<Value> {
        all.into_iter()
            .filter(|b| b["data"]["tenant"] == slug.as_str())
            .collect()
    };
    assert!(mine(bodies(&rx).await).is_empty());
    // Twice after: one event.
    mcp_forge::hosted::jobs::usage_pass(&h.state, at).await;
    mcp_forge::hosted::jobs::usage_pass(&h.state, at + Duration::minutes(5)).await;
    webhooks::deliver_due(&h.state, Utc::now()).await;
    let got = mine(bodies(&rx).await);
    assert_eq!(got.len(), 1, "{got:?}");
    let b = &got[0];
    assert_eq!(b["type"], "usage.hourly");
    assert_eq!(b["data"]["hour"], "2026-09-14T09:00:00Z");
    assert_eq!(b["data"]["items"][0]["tool"], "lookup");
    assert_eq!(b["data"]["items"][0]["project"], "shop");
    assert_eq!(b["data"]["items"][0]["calls"], 1);
}
