//! OTLP trace export, and the trace id kept with each call.
#![cfg(feature = "hosted")]

mod hosted_common;

use std::time::Duration;

use hosted_common::{call, Hosted};
use reqwest::Method;
use serde_json::json;
use tracing_subscriber::layer::SubscriberExt;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn spans_exported_and_trace_id_logged() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let collector = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/traces"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&collector)
        .await;
    let (telemetry, layer) = mcp_forge::hosted::telemetry::otlp(&collector.uri()).unwrap();
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer)).unwrap();

    let t = format!("o{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = h
        .ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let tid = forge_core::TenantId(created["id"].as_str().unwrap().parse().unwrap());
    let tool = json!({
        "name": "a", "description": "A tool", "enabled": true,
        "kind": { "type": "http", "method": "GET", "base_url": "http://127.0.0.1:9", "path_template": "/x" }
    });
    let bundle = json!({ "version": 1, "tools": [tool] }).to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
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
    let c = h.connect(&t, "shop", &key).await;
    call(&c, "a").await;

    let ts = h.state.store.tenant(tid);
    let project = ts.get_project_by_slug("shop").await.unwrap().id;
    let mut trace = None;
    for _ in 0..40 {
        let calls = ts
            .list_calls(project, &forge_store::CallFilter::default(), 10)
            .await
            .unwrap();
        if let Some(c) = calls.first() {
            trace = c.trace_id.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let trace = trace.expect("the call row has a trace id");
    assert_eq!(trace.len(), 32, "{trace}");
    let raw = hex::decode(&trace).unwrap();

    telemetry.flush();
    let got = collector.received_requests().await.unwrap();
    assert!(!got.is_empty(), "no spans exported");
    assert_eq!(got[0].headers["content-type"], "application/x-protobuf");
    let has_trace = got
        .iter()
        .any(|r| r.body.windows(raw.len()).any(|w| w == raw.as_slice()));
    assert!(has_trace, "no exported span carries trace {trace}");
    // The call's spans name the tenant and the tool, never the key.
    let all: Vec<u8> = got.iter().flat_map(|r| r.body.clone()).collect();
    let text = String::from_utf8_lossy(&all);
    assert!(text.contains(&t), "tenant slug missing from spans");
    assert!(text.contains("mcp.tool_call"));
    assert!(!text.contains(&key), "the access key reached a span");
}
