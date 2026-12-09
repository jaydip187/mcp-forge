//! Usage for billing through the operator API.
#![cfg(feature = "hosted")]

mod hosted_common;

use chrono::{DateTime, Duration, TimeZone, Utc};
use forge_core::{CallEntry, CallStatus, TenantId};
use hosted_common::{Hosted, BASE, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

fn hour() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 7, 9, 0, 0).unwrap()
}

/// A tenant with one project and `calls` (minutes past `hour()`, status,
/// ms), rolled up.
async fn seeded(h: &Hosted, calls: &[(i64, CallStatus, u64)]) -> (String, TenantId) {
    let slug = format!("u{}", &Uuid::new_v4().simple().to_string()[..10]);
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": slug, "name": slug }),
        )
        .await;
    let tid = TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let bundle = json!({ "version": 1, "tools": [] }).to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    let p = h
        .state
        .store
        .tenant(tid)
        .get_project_by_slug("shop")
        .await
        .unwrap()
        .id;
    let rows: Vec<(TenantId, CallEntry)> = calls
        .iter()
        .map(|&(m, status, ms)| {
            (
                tid,
                CallEntry {
                    id: Uuid::new_v4(),
                    project_id: p,
                    ts: hour() + Duration::minutes(m),
                    tool_id: None,
                    tool_name: "lookup".into(),
                    origin: "mcp".into(),
                    client: None,
                    arguments: json!({}),
                    status,
                    duration_ms: ms,
                    response_chars: 5,
                    upstream_status: None,
                    error: None,
                    approval: None,
                    api_key: None,
                    parent_id: None,
                    trace_id: None,
                },
            )
        })
        .collect();
    let op = h.state.store.operator();
    op.insert_calls(&rows).await.unwrap();
    op.rollup_hours(hour(), hour() + Duration::hours(24))
        .await
        .unwrap();
    (slug, tid)
}

fn range(slug: &str, extra: &str) -> String {
    format!("/usage?tenant={slug}&from=2026-10-07T00:00:00Z&to=2026-10-08T00:00:00Z{extra}")
}

#[tokio::test]
async fn usage_json_paginates_and_sums_days() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (slug, _) = seeded(
        &h,
        &[
            (1, CallStatus::Ok, 4),
            (2, CallStatus::Ok, 40),
            (3, CallStatus::Limited, 0),
            (61, CallStatus::Error, 300),
            (125, CallStatus::Ok, 1),
        ],
    )
    .await;
    // Hours, two to a page.
    let first = h
        .ok(Method::GET, &range(&slug, "&limit=2"), Value::Null)
        .await;
    let items = first["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let a = &items[0];
    assert_eq!(a["period"], "2026-10-07T09:00:00Z");
    assert_eq!(a["tenant"], slug.as_str());
    assert_eq!(a["project"], "shop");
    assert_eq!(a["tool"], "lookup");
    assert_eq!(a["calls"], 3);
    assert_eq!(a["rate_limited"], 1);
    assert_eq!(a["p50_ms"], 5);
    assert_eq!(a["p95_ms"], 50);
    let cursor = first["next_cursor"]
        .as_str()
        .expect("a next page")
        .to_owned();
    let rest = h
        .ok(
            Method::GET,
            &range(&slug, &format!("&limit=2&cursor={cursor}")),
            Value::Null,
        )
        .await;
    assert_eq!(rest["items"].as_array().unwrap().len(), 1);
    assert_eq!(rest["items"][0]["period"], "2026-10-07T11:00:00Z");
    assert!(rest["next_cursor"].is_null());
    // One day.
    let day = h
        .ok(Method::GET, &range(&slug, "&granularity=day"), Value::Null)
        .await;
    let d = &day["items"].as_array().unwrap();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0]["period"], "2026-10-07T00:00:00Z");
    assert_eq!(d[0]["calls"], 5);
    assert_eq!(d[0]["errors"], 1);
    assert_eq!(d[0]["duration_ms_sum"], 345);
}

#[tokio::test]
async fn usage_csv() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (slug, _) = seeded(&h, &[(1, CallStatus::Ok, 4), (61, CallStatus::Ok, 4)]).await;
    let r = h
        .http(BASE)
        .get(h.url(BASE, &format!("/operator/v1{}", range(&slug, ""))))
        .bearer_auth(BOOT)
        .header("accept", "text/csv")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/csv"));
    let body = r.text().await.unwrap();
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines.len(), 3, "{body}");
    assert!(lines[0].starts_with("period,tenant,tenant_id,project,project_id,tool,calls,"));
    assert!(lines[1].starts_with(&format!("2026-10-07T09:00:00Z,{slug},")));
}

#[tokio::test]
async fn usage_needs_scope_and_a_sane_range() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let tok = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": "calls-only", "scopes": ["calls:read"] }),
        )
        .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s, _) = h.api(Method::GET, "/usage", &tok, Value::Null).await;
    assert_eq!(s, 403);
    let (s, _) = h
        .api(
            Method::GET,
            "/usage?from=2026-10-08T00:00:00Z&to=2026-10-07T00:00:00Z",
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 400);
    let (s, _) = h
        .api(Method::GET, "/usage?granularity=week", BOOT, Value::Null)
        .await;
    assert_eq!(s, 400);
}

#[tokio::test]
async fn metering_end_to_end() {
    use chrono::DurationRound;
    use wiremock::{Mock, MockServer, ResponseTemplate};
    // Open egress: the webhook receiver is local. The tool still fails
    // (nothing listens on port 9), which is what it is meant to do here.
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let rx = MockServer::start().await;
    Mock::given(wiremock::matchers::method("POST"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&rx)
        .await;
    let hook = h
        .ok(
            Method::POST,
            "/webhooks",
            json!({ "url": format!("{}/usage", rx.uri()), "events": ["usage.hourly"] }),
        )
        .await;
    let secret = hook["secret"].as_str().unwrap().to_owned();

    let slug = format!("e{}", &Uuid::new_v4().simple().to_string()[..10]);
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": slug, "name": slug }),
        )
        .await;
    let tid = TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let tool = json!({
        "name": "lookup", "description": "Look up", "enabled": true,
        "kind": { "type": "http", "method": "GET", "base_url": "http://127.0.0.1:9", "path_template": "/x" }
    });
    let bundle = json!({ "version": 1, "tools": [tool] }).to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    h.allow_keys(&slug).await;
    let key = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/projects/shop/keys"),
            json!({ "name": "agent", "owner": h.owner(&slug).await }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();

    // Traffic.
    let hour = Utc::now().duration_trunc(Duration::hours(1)).unwrap();
    let c = h.connect(&slug, "shop", &key).await;
    hosted_common::call(&c, "lookup").await;
    hosted_common::call(&c, "lookup").await;
    let ts = h.state.store.tenant(tid);
    let project = ts.get_project_by_slug("shop").await.unwrap().id;
    for _ in 0..40 {
        let n = ts
            .list_calls(project, &forge_store::CallFilter::default(), 10)
            .await
            .unwrap()
            .len();
        if n == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    if Utc::now().duration_trunc(Duration::hours(1)).unwrap() != hour {
        eprintln!("skipped: the hour turned during the test");
        return;
    }

    // The worker's round, run as if the hour had closed ten minutes ago.
    mcp_forge::hosted::jobs::usage_pass(&h.state, hour + Duration::minutes(70)).await;

    // Pull: /usage.
    let from = hour.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let to = (hour + Duration::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let u = h
        .ok(
            Method::GET,
            &format!("/usage?tenant={slug}&from={from}&to={to}"),
            Value::Null,
        )
        .await;
    let item = &u["items"][0];
    assert_eq!(item["tool"], "lookup", "{u}");
    assert_eq!(item["project"], "shop");
    assert_eq!(item["calls"], 2);
    assert_eq!(item["errors"], 2);

    // Push: one signed usage.hourly for this tenant.
    mcp_forge::hosted::webhooks::deliver_due(&h.state, Utc::now()).await;
    let got: Vec<_> = rx
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| {
            serde_json::from_slice::<Value>(&r.body).unwrap()["data"]["tenant"] == slug.as_str()
        })
        .collect();
    assert_eq!(got.len(), 1);
    let r = &got[0];
    let body = String::from_utf8(r.body.clone()).unwrap();
    let ev: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ev["type"], "usage.hourly");
    assert_eq!(ev["data"]["hour"], from.as_str());
    assert_eq!(ev["data"]["items"][0]["calls"], 2);
    let sig = r.headers["x-forge-signature"].to_str().unwrap();
    let (t, v1) = sig
        .strip_prefix("t=")
        .and_then(|s| s.split_once(",v1="))
        .unwrap();
    let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    assert!(ring::hmac::verify(
        &k,
        format!("{t}.{body}").as_bytes(),
        &hex::decode(v1).unwrap()
    )
    .is_ok());
}
