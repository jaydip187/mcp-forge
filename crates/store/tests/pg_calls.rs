//! The hosted call log: monthly partitions, row-level security on them,
//! and the batch writer.
#![cfg(feature = "pg")]

use chrono::{SubsecRound, TimeZone, Utc};
use forge_core::{CallEntry, CallStatus, ProjectInput};
use forge_store::{pg_test, CallFilter, CallSink, Store};
use serde_json::json;
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn call(project_id: Uuid) -> CallEntry {
    CallEntry {
        id: Uuid::new_v4(),
        project_id,
        ts: Utc::now().trunc_subsecs(3),
        tool_id: None,
        tool_name: "get_user".into(),
        origin: "mcp".into(),
        client: None,
        arguments: json!({}),
        status: CallStatus::Ok,
        duration_ms: 1,
        response_chars: 2,
        upstream_status: Some(200),
        error: None,
        approval: None,
        api_key: None,
        parent_id: None,
        trace_id: None,
    }
}

/// A tenant row as the schema of that time took it (before later columns).
async fn old_tenant(s: &Store) -> forge_core::TenantId {
    let id = forge_core::TenantId(Uuid::new_v4());
    sqlx::query(
        "INSERT INTO tenants (id, slug, name, status, policy, data_key, data_key_kek, created_at, updated_at)          VALUES ($1, $2, 'Old', 'active', '{}', $3, 'test', now(), now())",
    )
    .bind(id.0.to_string())
    .bind(format!("t{}", &Uuid::new_v4().simple().to_string()[..12]))
    .bind(vec![0u8; 32])
    .execute(pg_test::operator_pool(s))
    .await
    .unwrap();
    id
}

async fn project(s: &Store) -> (forge_store::TenantStore, Uuid) {
    project_of(s, pg_test::new_tenant(s).await).await
}

async fn project_of(s: &Store, tenant: forge_core::TenantId) -> (forge_store::TenantStore, Uuid) {
    let t = s.tenant(tenant);
    let p = t
        .create_project(&ProjectInput {
            name: "CRM".into(),
            slug: None,
        })
        .await
        .unwrap();
    (t, p.id)
}

async fn count(t: &forge_store::TenantStore, p: Uuid) -> usize {
    t.list_calls(p, &CallFilter::default(), 500)
        .await
        .unwrap()
        .len()
}

#[tokio::test]
async fn partitioned_call_log_keeps_rows_and_rls() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    // A database at the schema before partitioning, with a call in it.
    let (old, owner) = pg_test::store_until(NAME, 4).await.unwrap();
    let (ot, op) = project_of(&old, old_tenant(&old).await).await;
    // Written as the code of that time did (no later columns).
    let c = call(op);
    sqlx::query(
        "INSERT INTO call_log (tenant_id, id, project_id, ts, tool_name, origin, arguments, status,          duration_ms, response_chars) VALUES ($1, $2, $3, $4, $5, 'mcp', '{}', 'ok', 1, 1)",
    )
    .bind(ot.tenant().0.to_string())
    .bind(c.id.to_string())
    .bind(op.to_string())
    .bind(c.ts)
    .bind(&c.tool_name)
    .execute(pg_test::operator_pool(&old))
    .await
    .unwrap();
    Store::migrate_pg(&owner).await.unwrap();
    assert_eq!(count(&ot, op).await, 1, "row kept by the migration");
    let kind: String =
        sqlx::query_scalar("SELECT relkind::text FROM pg_class WHERE relname = 'call_log'")
            .fetch_one(pg_test::operator_pool(&old))
            .await
            .unwrap();
    assert_eq!(kind, "p");

    // Tenants stay apart on the partitioned table.
    let (a, pa) = project(&s).await;
    let (b, _) = project(&s).await;
    a.append_call(&call(pa)).await.unwrap();
    assert_eq!(count(&a, pa).await, 1);
    assert!(
        b.list_calls(pa, &CallFilter::default(), 10).await.is_err() || count(&b, pa).await == 0
    );
    // The app role can't go around the parent's policy.
    let month = format!("call_log_{}", Utc::now().format("%Y_%m"));
    let direct = sqlx::query(&format!("SELECT * FROM {month}"))
        .fetch_all(pg_test::app_pool(&s))
        .await;
    assert!(direct.is_err(), "forge_app read a partition directly");
}

#[tokio::test]
async fn writer_drains_on_shutdown() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (sink, mut queue) = CallSink::new(10_000);
    assert!(s.set_call_sink(sink));
    let (t, p) = project(&s).await;
    // Queued before the writer starts and stopped at once: only the drain
    // writes them.
    for _ in 0..120 {
        t.append_call(&call(p)).await.unwrap();
    }
    forge_store::write_calls(s.operator(), &mut queue, async {}).await;
    assert_eq!(count(&t, p).await, 120);
}

#[tokio::test]
async fn full_queue_drops_and_counts() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (sink, _queue) = CallSink::new(2);
    let counter = sink.clone();
    s.set_call_sink(sink);
    let (t, p) = project(&s).await;
    for _ in 0..5 {
        t.append_call(&call(p)).await.unwrap();
    }
    assert_eq!(counter.dropped(), 3);
}

#[tokio::test]
async fn old_partitions_drop() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let op = s.operator();
    let jan = Utc.with_ymd_and_hms(2020, 1, 10, 0, 0, 0).unwrap();
    op.maintain_call_partitions(jan, 1, chrono::Duration::days(3650))
        .await
        .unwrap();
    let mar = Utc.with_ymd_and_hms(2020, 3, 15, 0, 0, 0).unwrap();
    op.maintain_call_partitions(mar, 1, chrono::Duration::days(30))
        .await
        .unwrap();
    let parts: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
         WHERE i.inhparent = 'call_log'::regclass AND c.relname LIKE 'call_log_2020%' ORDER BY 1",
    )
    .fetch_all(pg_test::operator_pool(&s))
    .await
    .unwrap();
    assert_eq!(
        parts,
        ["call_log_2020_02", "call_log_2020_03", "call_log_2020_04"]
    );
}
