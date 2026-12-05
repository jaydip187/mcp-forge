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

/// Starts the jobs; they stop with the node.
pub fn spawn(state: &HostedState) {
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
