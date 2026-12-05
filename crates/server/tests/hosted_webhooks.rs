//! Signed operator webhooks: endpoints, the outbox and delivery.
#![cfg(feature = "hosted")]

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
