//! The usage rollup catches up after the worker was down, and the webhook
//! outbox doesn't keep old deliveries forever.
#![cfg(feature = "hosted")]

mod hosted_common;

use chrono::{Duration, DurationRound, Utc};
use forge_core::{CallEntry, CallStatus, TenantId};
use hosted_common::Hosted;
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

#[tokio::test]
async fn rollup_catches_up_after_an_outage() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": "late", "name": "Late" }),
        )
        .await;
    let tid = TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let bundle = json!({ "version": 1, "tools": [] }).to_string();
    h.ok(
        Method::POST,
        "/tenants/late/projects?dry_run=false",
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
    let now = Utc::now();
    let this_hour = now.duration_trunc(Duration::hours(1)).unwrap();
    // A call five hours ago; the last round ran six hours ago.
    let missed = this_hour - Duration::hours(5);
    let entry = CallEntry {
        id: Uuid::new_v4(),
        project_id: p,
        ts: missed + Duration::minutes(10),
        tool_id: None,
        tool_name: "lookup".into(),
        origin: "mcp".into(),
        client: None,
        arguments: json!({}),
        status: CallStatus::Ok,
        duration_ms: 7,
        response_chars: 5,
        upstream_status: None,
        error: None,
        approval: None,
        api_key: None,
        parent_id: None,
        trace_id: None,
    };
    let op = h.state.store.operator();
    op.insert_calls(&[(tid, entry)]).await.unwrap();
    op.set_watermark("usage-rollup", this_hour - Duration::hours(6))
        .await
        .unwrap();

    mcp_forge::hosted::jobs::usage_pass(&h.state, now).await;

    let from = missed.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let to = (missed + Duration::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let u = h
        .ok(
            Method::GET,
            &format!("/usage?tenant=late&from={from}&to={to}"),
            Value::Null,
        )
        .await;
    assert_eq!(u["items"][0]["calls"], 1, "{u}");
    assert_eq!(op.watermark("usage-rollup").await.unwrap(), Some(this_hour));
}

#[tokio::test]
async fn old_deliveries_are_pruned() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let op = h.state.store.operator();
    let ep = op
        .create_webhook(
            "https://hooks.example.com/x",
            &["prune.test".to_owned()],
            b"w",
            "k",
        )
        .await
        .unwrap();
    let old = Utc::now() - Duration::days(40);
    for key in ["delivered", "failed", "pending"] {
        op.enqueue_event("prune.test", &json!({}), key, old)
            .await
            .unwrap();
    }
    let pool = forge_store::pg_test::operator_pool(&h.state.store);
    sqlx::query("UPDATE webhook_outbox SET delivered_at = $2 WHERE endpoint_id = $1 AND idempotency_key = 'delivered'")
        .bind(&ep.id)
        .bind(old)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE webhook_outbox SET failed_at = $2 WHERE endpoint_id = $1 AND idempotency_key = 'failed'")
        .bind(&ep.id)
        .bind(old)
        .execute(pool)
        .await
        .unwrap();

    let gone = op
        .prune_webhook_outbox(Utc::now() - Duration::days(30))
        .await
        .unwrap();
    assert_eq!(gone, 2);
    let left: Vec<String> =
        sqlx::query_scalar("SELECT idempotency_key FROM webhook_outbox WHERE endpoint_id = $1")
            .bind(&ep.id)
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(left, ["pending"], "undelivered rows stay");
}
