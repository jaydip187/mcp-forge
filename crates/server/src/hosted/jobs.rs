//! Background jobs, run on `all` and `worker` nodes. Each round of a job
//! takes a Postgres advisory lock, so with several nodes it runs once.

use std::time::Duration;

use forge_store::{Store, StoreError};

use super::HostedState;
use crate::faults::supervised;

/// Months of call log partitions made ahead of time.
const CALL_MONTHS_AHEAD: u32 = 2;

/// How often deleted tenants and expired sign-ins are purged, and the call
/// log's partitions kept.
const PURGE_EVERY: Duration = Duration::from_secs(3600);

/// Runs `f` unless another node is running job `name`; whether it ran.
pub async fn run_locked<F, Fut>(store: &Store, name: &str, f: F) -> Result<bool, StoreError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    Ok(store.operator().run_locked(name, f).await?.is_some())
}

/// How often the current and previous hour's usage are recomputed.
const ROLLUP_EVERY: Duration = Duration::from_secs(300);

/// Recomputes usage for the previous and current hour (late calls for the
/// previous hour are still picked up). Whether this node ran it.
pub async fn roll_up_usage(state: &HostedState) -> Result<bool, StoreError> {
    run_locked(&state.store, "usage-rollup", || {
        usage_pass(state, chrono::Utc::now())
    })
    .await
}

/// How often tenant keys are checked against the current KEK.
const REWRAP_EVERY: Duration = Duration::from_secs(24 * 3600);

/// Rewraps tenant keys not wrapped by the current KEK: (rewrapped, failed).
pub async fn rewrap_keys(state: &HostedState) -> Result<(usize, usize), String> {
    forge_hosted::rotation::rewrap_keys(&state.store.operator(), &state.deks).await
}

/// How long an ended approval request is kept (the call log keeps the record).
const KEEP_APPROVALS_HOURS: i64 = 24;
/// How often rollouts another node left unfinished are looked for.
const RESUME_EVERY: Duration = Duration::from_secs(120);
/// How often due webhook deliveries are sent.
const WEBHOOKS_EVERY: Duration = Duration::from_secs(2);

/// Starts the jobs; they stop with the node.
pub fn spawn(state: &HostedState) {
    // At start (a KEK change takes effect on restart) and daily.
    let job_state = state.clone();
    supervised("kek-rewrap", state.shutdown.clone(), move || {
        let s = job_state.clone();
        async move {
            loop {
                let st = s.clone();
                let ran = run_locked(&s.store, "kek-rewrap", || async move {
                    match rewrap_keys(&st).await {
                        Ok((0, 0)) => {}
                        Ok((done, failed)) => {
                            tracing::info!(
                                rewrapped = done,
                                failed,
                                "workspace keys rewrapped under the current KEK"
                            )
                        }
                        Err(e) => tracing::error!(error = %e, "could not rewrap workspace keys"),
                    }
                })
                .await;
                if let Err(e) = ran {
                    tracing::error!(error = %e, "could not take the KEK rewrap lock");
                }
                tokio::select! {
                    () = s.shutdown.cancelled() => break,
                    () = tokio::time::sleep(REWRAP_EVERY) => {}
                }
            }
        }
    });
    let job_state = state.clone();
    supervised("webhook-delivery", state.shutdown.clone(), move || {
        let s = job_state.clone();
        async move {
            loop {
                let st = s.clone();
                let ran = run_locked(&s.store, "webhook-delivery", || async move {
                    super::webhooks::deliver_due(&st, chrono::Utc::now()).await;
                })
                .await;
                if let Err(e) = ran {
                    tracing::error!(error = %e, "could not take the webhook delivery lock");
                }
                tokio::select! {
                    () = s.shutdown.cancelled() => break,
                    () = tokio::time::sleep(WEBHOOKS_EVERY) => {}
                }
            }
        }
    });
    let job_state = state.clone();
    supervised("usage-rollup", state.shutdown.clone(), move || {
        let s = job_state.clone();
        async move {
            loop {
                if let Err(e) = roll_up_usage(&s).await {
                    tracing::error!(error = %e, "could not take the usage rollup lock");
                }
                tokio::select! {
                    () = s.shutdown.cancelled() => break,
                    () = tokio::time::sleep(ROLLUP_EVERY) => {}
                }
            }
        }
    });
    let job_state = state.clone();
    supervised("approvals-cleanup", state.shutdown.clone(), move || {
        let s = job_state.clone();
        async move {
            loop {
                let st = s.clone();
                let ran = run_locked(&s.store, "approvals-cleanup", || async move {
                    let before = chrono::Utc::now() - chrono::Duration::hours(KEEP_APPROVALS_HOURS);
                    if let Err(e) = st.store.operator().delete_ended_approvals(before).await {
                        tracing::error!(error = %e, "could not delete old approval requests");
                    }
                })
                .await;
                if let Err(e) = ran {
                    tracing::error!(error = %e, "could not take the approvals cleanup lock");
                }
                tokio::select! {
                    () = s.shutdown.cancelled() => break,
                    () = tokio::time::sleep(PURGE_EVERY) => {}
                }
            }
        }
    });
    // After a restart: finish rollouts that were cut short. Then keep looking
    // for ones another node (an API node has no jobs) left unfinished.
    let job_state = state.clone();
    supervised("rollouts", state.shutdown.clone(), move || {
        let s = job_state.clone();
        async move {
            let st = s.clone();
            if let Err(e) = run_locked(&s.store, "rollout-catch-up", || async move {
                super::templates::rollout::catch_up(&st);
            })
            .await
            {
                tracing::error!(error = %e, "could not take the rollout catch-up lock");
            }
            loop {
                tokio::select! {
                    () = s.shutdown.cancelled() => break,
                    () = tokio::time::sleep(RESUME_EVERY) => {}
                }
                let st = s.clone();
                let ran = run_locked(&s.store, "rollout-resume", || async move {
                    if let Err(e) = super::templates::rollout::resume(&st).await {
                        tracing::error!(error = %e, "could not resume unfinished rollouts");
                    }
                })
                .await;
                if let Err(e) = ran {
                    tracing::error!(error = %e, "could not take the rollout resume lock");
                }
            }
        }
    });
    let job_state = state.clone();
    supervised("purge", state.shutdown.clone(), move || {
        let state = job_state.clone();
        async move {
            let (store, grace, stop) = (
                state.store.clone(),
                state.cfg.purge_grace,
                state.shutdown.clone(),
            );
            let retention = chrono::Duration::from_std(state.cfg.call_log_retention)
                .unwrap_or(chrono::Duration::days(30));
            let domains_state = state;
            loop {
                let op = store.operator();
                let ran = run_locked(&store, "purge", || async {
                match op.purge_deleted(grace).await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(tenants = n, "purged deleted tenants"),
                    Err(e) => tracing::error!(error = %e, "could not purge deleted tenants"),
                }
                let replaced_before =
                    chrono::Utc::now() - chrono::Duration::days(forge_store::SECRET_RESTORE_DAYS);
                if let Err(e) = op.prune_superseded_secrets(replaced_before).await {
                    tracing::error!(error = %e, "could not prune old secret versions");
                }
                let retired_before = chrono::Utc::now()
                    - chrono::Duration::days(forge_hosted::identity::RETIRED_PUBLISHED_DAYS);
                if let Err(e) = op.purge_retired_signing_keys(retired_before).await {
                    tracing::error!(error = %e, "could not purge retired signing keys");
                }
                let sent_before = chrono::Utc::now() - chrono::Duration::days(OUTBOX_KEEP_DAYS);
                if let Err(e) = op.prune_webhook_outbox(sent_before).await {
                    tracing::error!(error = %e, "could not prune old webhook deliveries");
                }
                if let Err(e) = op.purge_expired_people().await {
                    tracing::error!(error = %e, "could not purge expired sessions and sign-ins");
                }
                if let Err(e) = super::domains::recheck(&domains_state).await {
                    tracing::error!(error = %e, "could not check custom domains");
                }
            })
            .await;
                if let Err(e) = ran {
                    tracing::error!(error = %e, "could not take the purge lock");
                }
                let ran = run_locked(&store, "call-partitions", || async {
                    if let Err(e) = op
                        .maintain_call_partitions(chrono::Utc::now(), CALL_MONTHS_AHEAD, retention)
                        .await
                    {
                        tracing::error!(error = %e, "could not keep the call log partitions");
                    }
                })
                .await;
                if let Err(e) = ran {
                    tracing::error!(error = %e, "could not take the call partitions lock");
                }
                tokio::select! {
                    () = stop.cancelled() => break,
                    () = tokio::time::sleep(PURGE_EVERY) => {}
                }
            }
        }
    });
}

/// An hour is announced once it ended this long ago (late calls have
/// mostly arrived).
const ANNOUNCE_AFTER: i64 = 5;
/// Closed hours looked at for announcing, so a node down for a while
/// still sends the ones it missed.
const ANNOUNCE_HOURS: i64 = 3;

/// Days delivered (or given-up) webhook deliveries are kept; longer than
/// [`CATCH_UP_DAYS`], so a catch-up never sends an event twice.
const OUTBOX_KEEP_DAYS: i64 = 30;

/// How far back a usage round catches up after the worker was down.
const CATCH_UP_DAYS: i64 = 7;
const USAGE_WATERMARK: &str = "usage-rollup";

/// One usage round at `now`: recompute every hour since the last round
/// (at least the previous and current hour; at most [`CATCH_UP_DAYS`]
/// back), then queue a `usage.hourly` event per tenant for each closed hour
/// in that span (once per tenant, hour and endpoint).
pub async fn usage_pass(state: &HostedState, now: chrono::DateTime<chrono::Utc>) {
    use chrono::{DurationRound, TimeDelta};
    let op = state.store.operator();
    let hour = TimeDelta::hours(1);
    let Ok(this_hour) = now.duration_trunc(hour) else {
        return;
    };
    let last = match op.watermark(USAGE_WATERMARK).await {
        Ok(w) => w,
        Err(e) => {
            tracing::error!(error = %e, "could not read the usage watermark");
            None
        }
    };
    let from = last
        .unwrap_or(this_hour)
        .min(this_hour - hour)
        .max(this_hour - TimeDelta::days(CATCH_UP_DAYS));
    if let Err(e) = op.rollup_hours(from, this_hour + hour).await {
        tracing::error!(error = %e, "could not roll up usage");
        return;
    }
    let mut ok = true;
    let mut h = from.min(this_hour - hour * ANNOUNCE_HOURS as i32);
    while h < this_hour {
        if h + hour + TimeDelta::minutes(ANNOUNCE_AFTER) <= now {
            if let Err(e) = announce_hour(state, h).await {
                tracing::error!(error = %e, "could not queue usage.hourly events");
                ok = false;
            }
        }
        h += hour;
    }
    // Hours before this one are rolled up (and announced); the previous
    // hour is recomputed every round anyway, for late rows.
    if ok && last.is_none_or(|l| l < this_hour) {
        if let Err(e) = op.set_watermark(USAGE_WATERMARK, this_hour).await {
            tracing::error!(error = %e, "could not save the usage watermark");
        }
    }
}

async fn announce_hour(
    state: &HostedState,
    hour: chrono::DateTime<chrono::Utc>,
) -> Result<(), StoreError> {
    let op = state.store.operator();
    let mut q = forge_store::UsageQuery {
        from: hour,
        to: hour + chrono::TimeDelta::hours(1),
        tenant: None,
        granularity: forge_store::Granularity::Hour,
        after: None,
        limit: forge_store::MAX_USAGE_PAGE,
    };
    // Rows come ordered by tenant within the hour.
    let mut current: Option<(String, String, Vec<serde_json::Value>)> = None;
    loop {
        let page = op.usage(&q).await?;
        for r in &page {
            if current.as_ref().is_some_and(|c| c.0 != r.tenant_id) {
                let (id, slug, items) = current.take().expect("checked");
                announce_tenant(state, hour, &id, &slug, items).await?;
            }
            let c =
                current.get_or_insert_with(|| (r.tenant_id.clone(), r.tenant_slug.clone(), vec![]));
            c.2.push(serde_json::json!({
                "project": r.project_slug, "project_id": r.project_id, "tool": r.tool,
                "calls": r.calls, "errors": r.errors, "denied": r.denied,
                "rate_limited": r.rate_limited, "duration_ms_sum": r.duration_ms_sum,
                "response_chars_sum": r.response_chars_sum,
                "p50_ms": r.percentile(0.50), "p95_ms": r.percentile(0.95), "p99_ms": r.percentile(0.99),
            }));
        }
        match page.last() {
            Some(last) if page.len() as u32 == q.limit => q.after = Some(last.cursor()),
            _ => break,
        }
    }
    if let Some((id, slug, items)) = current {
        announce_tenant(state, hour, &id, &slug, items).await?;
    }
    Ok(())
}

async fn announce_tenant(
    state: &HostedState,
    hour: chrono::DateTime<chrono::Utc>,
    tenant_id: &str,
    slug: &str,
    items: Vec<serde_json::Value>,
) -> Result<(), StoreError> {
    let at = hour.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    super::webhooks::enqueue(
        state,
        "usage.hourly",
        serde_json::json!({ "tenant_id": tenant_id, "tenant": slug, "hour": at, "items": items }),
        &format!("usage.hourly:{tenant_id}:{at}"),
    )
    .await
    .map(|_| ())
}
