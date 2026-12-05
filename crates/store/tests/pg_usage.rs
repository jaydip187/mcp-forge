//! Hourly usage rolled up from the call log.
#![cfg(feature = "pg")]

use chrono::{DateTime, Duration, TimeZone, Utc};
use forge_core::{CallEntry, CallStatus, ProjectInput};
use forge_store::{pg_test, Granularity, Store, TenantStore, UsageQuery, UsageRow};
use serde_json::json;
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn call(project_id: Uuid, ts: DateTime<Utc>, status: CallStatus, ms: u64) -> CallEntry {
    CallEntry {
        id: Uuid::new_v4(),
        project_id,
        ts,
        tool_id: None,
        tool_name: "get_user".into(),
        origin: "mcp".into(),
        client: None,
        arguments: json!({}),
        status,
        duration_ms: ms,
        response_chars: 10,
        upstream_status: None,
        error: None,
        approval: None,
        api_key: None,
        parent_id: None,
        trace_id: None,
    }
}

async fn project(s: &Store) -> (forge_core::TenantId, TenantStore, Uuid) {
    let tid = pg_test::new_tenant(s).await;
    let t = s.tenant(tid);
    let p = t
        .create_project(&ProjectInput {
            name: "CRM".into(),
            slug: None,
        })
        .await
        .unwrap();
    (tid, t, p.id)
}

fn hour() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 3, 10, 0, 0).unwrap()
}

async fn rows(s: &Store, t: forge_core::TenantId, g: Granularity) -> Vec<UsageRow> {
    s.operator()
        .usage(&UsageQuery {
            from: hour() - Duration::days(1),
            to: hour() + Duration::days(1),
            tenant: Some(t),
            granularity: g,
            after: None,
            limit: 100,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn rollup_counts_statuses_and_buckets() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (tid, t, p) = project(&s).await;
    let at = |m: i64| hour() + Duration::minutes(m);
    for (m, st, ms) in [
        (1, CallStatus::Ok, 3),
        (2, CallStatus::Ok, 7),
        (3, CallStatus::Error, 60),
        (4, CallStatus::UnknownTool, 0),
        (5, CallStatus::NotApproved, 0),
        (6, CallStatus::Limited, 0),
        (7, CallStatus::Limited, 0),
        (59, CallStatus::Ok, 20_000),
    ] {
        t.append_call(&call(p, at(m), st, ms)).await.unwrap();
    }
    // Another hour, not in this one.
    t.append_call(&call(p, at(61), CallStatus::Ok, 1))
        .await
        .unwrap();
    s.operator()
        .rollup_hours(hour(), hour() + Duration::hours(1))
        .await
        .unwrap();
    // Other tests roll up neighbouring hours of every tenant too.
    let r: Vec<_> = rows(&s, tid, Granularity::Hour)
        .await
        .into_iter()
        .filter(|r| r.period == hour())
        .collect();
    assert_eq!(r.len(), 1, "{r:?}");
    let r = &r[0];
    assert_eq!(r.period, hour());
    assert_eq!(r.project_id, p);
    assert_eq!(r.tool, "get_user");
    assert_eq!((r.calls, r.errors, r.denied, r.rate_limited), (8, 2, 1, 2));
    assert_eq!(r.duration_ms_sum, 3 + 7 + 60 + 20_000);
    assert_eq!(r.response_chars_sum, 80);
    // <=5: 3 ms and four 0 ms; <=10: 7; <=100: 60; +Inf: 20 s.
    assert_eq!(r.buckets, [5, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1]);
}

#[tokio::test]
async fn rollup_is_idempotent_and_picks_up_late_rows() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (tid, t, p) = project(&s).await;
    let op = s.operator();
    let (from, to) = (hour(), hour() + Duration::hours(1));
    t.append_call(&call(p, hour() + Duration::minutes(5), CallStatus::Ok, 1))
        .await
        .unwrap();
    op.rollup_hours(from, to).await.unwrap();
    op.rollup_hours(from, to).await.unwrap();
    assert_eq!(rows(&s, tid, Granularity::Hour).await[0].calls, 1);
    // A late row for the same hour.
    t.append_call(&call(p, hour() + Duration::minutes(6), CallStatus::Ok, 1))
        .await
        .unwrap();
    op.rollup_hours(from, to).await.unwrap();
    assert_eq!(rows(&s, tid, Granularity::Hour).await[0].calls, 2);
}

#[tokio::test]
async fn days_sum_their_hours_and_pages_follow_the_cursor() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (tid, t, p) = project(&s).await;
    for h in [0, 1, 5] {
        t.append_call(&call(p, hour() + Duration::hours(h), CallStatus::Ok, 1))
            .await
            .unwrap();
    }
    s.operator()
        .rollup_hours(hour(), hour() + Duration::hours(6))
        .await
        .unwrap();
    let days = rows(&s, tid, Granularity::Day).await;
    assert_eq!(days.len(), 1);
    assert_eq!(days[0].calls, 3);
    assert_eq!(
        days[0].period,
        Utc.with_ymd_and_hms(2026, 11, 3, 0, 0, 0).unwrap()
    );
    // Hours, two to a page.
    let q = |after| UsageQuery {
        from: hour(),
        to: hour() + Duration::hours(6),
        tenant: Some(tid),
        granularity: Granularity::Hour,
        after,
        limit: 2,
    };
    let first = s.operator().usage(&q(None)).await.unwrap();
    assert_eq!(first.len(), 2);
    let rest = s
        .operator()
        .usage(&q(Some(first[1].cursor())))
        .await
        .unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].period, hour() + Duration::hours(5));
}

#[test]
fn percentiles_from_buckets() {
    let r = UsageRow {
        calls: 10,
        buckets: [5, 3, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1],
        ..UsageRow::default()
    };
    assert_eq!(r.percentile(0.5), Some(5));
    assert_eq!(r.percentile(0.8), Some(10));
    assert_eq!(r.percentile(0.9), Some(100));
    // Above the last bound.
    assert_eq!(r.percentile(0.99), None);
    assert_eq!(UsageRow::default().percentile(0.5), None);
}
