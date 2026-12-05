//! Background jobs, run on `all` and `worker` nodes. Each round of a job
//! takes a Postgres advisory lock, so with several nodes it runs once.

use std::time::Duration;

use forge_store::{Store, StoreError};

use super::HostedState;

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
    let op = state.store.operator();
    run_locked(&state.store, "usage-rollup", || async move {
        let now = chrono::Utc::now();
        match op
            .rollup_hours(
                now - chrono::Duration::hours(1),
                now + chrono::Duration::hours(1),
            )
            .await
        {
            Ok(_) => {}
            Err(e) => tracing::error!(error = %e, "could not roll up usage"),
        }
    })
    .await
}

/// How often due webhook deliveries are sent.
const WEBHOOKS_EVERY: Duration = Duration::from_secs(2);

/// Starts the jobs; they stop with the node.
pub fn spawn(state: &HostedState) {
    let s = state.clone();
    tokio::spawn(async move {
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
    });
    let s = state.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = roll_up_usage(&s).await {
                tracing::error!(error = %e, "could not take the usage rollup lock");
            }
            tokio::select! {
                () = s.shutdown.cancelled() => break,
                () = tokio::time::sleep(ROLLUP_EVERY) => {}
            }
        }
    });
    // After a restart: finish rollouts that were cut short.
    let s = state.clone();
    tokio::spawn(async move {
        let st = s.clone();
        if let Err(e) = run_locked(&s.store, "rollout-catch-up", || async move {
            super::templates::rollout::catch_up(&st);
        })
        .await
        {
            tracing::error!(error = %e, "could not take the rollout catch-up lock");
        }
    });
    let (store, grace, stop) = (
        state.store.clone(),
        state.cfg.purge_grace,
        state.shutdown.clone(),
    );
    let retention = chrono::Duration::from_std(state.cfg.call_log_retention)
        .unwrap_or(chrono::Duration::days(30));
    tokio::spawn(async move {
        loop {
            let op = store.operator();
            let ran = run_locked(&store, "purge", || async {
                match op.purge_deleted(grace).await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(tenants = n, "purged deleted tenants"),
                    Err(e) => tracing::error!(error = %e, "could not purge deleted tenants"),
                }
                if let Err(e) = op.purge_expired_people().await {
                    tracing::error!(error = %e, "could not purge expired sessions and sign-ins");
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
    });
}
