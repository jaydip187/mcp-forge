//! Hosted call log at volume: tool calls go to a bounded queue and a
//! writer task inserts them in batches through the operator pool, so a
//! tool call never waits on its log row.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use forge_core::{CallEntry, TenantId};
use tokio::sync::mpsc;

use crate::OperatorStore;

/// Rows per insert statement.
pub const CALL_BATCH: usize = 500;

/// The receiving end, for [`write_calls`].
pub type CallQueue = mpsc::Receiver<(TenantId, CallEntry)>;

/// Where `append_call` sends rows once set with [`crate::Store::set_call_sink`].
#[derive(Clone, Debug)]
pub struct CallSink {
    pub(crate) tx: mpsc::Sender<(TenantId, CallEntry)>,
    dropped: Arc<AtomicU64>,
}

impl CallSink {
    /// A sink holding at most `capacity` unwritten rows.
    pub fn new(capacity: usize) -> (Self, CallQueue) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (
            Self {
                tx,
                dropped: Arc::default(),
            },
            rx,
        )
    }

    /// Rows left out of the log because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// `false` when the row was dropped (queue full) and `Err` with the row
    /// back when the writer is gone.
    pub(crate) fn send(&self, t: TenantId, e: &CallEntry) -> Result<bool, ()> {
        match self.tx.try_send((t, e.clone())) {
            Ok(()) => Ok(true),
            Err(mpsc::error::TrySendError::Full(_)) => {
                let n = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
                if n == 1 || n.is_multiple_of(1000) {
                    tracing::warn!(
                        dropped = n,
                        "call log queue full; calls left out of the log"
                    );
                }
                Ok(false)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(()),
        }
    }
}

/// Writes queued calls until `stop` resolves, then writes what is still
/// queued and returns. Each batch is what is waiting, up to [`CALL_BATCH`].
pub async fn write_calls(op: OperatorStore, mut queue: CallQueue, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    let mut batch = Vec::with_capacity(CALL_BATCH);
    loop {
        tokio::select! {
            // Stop first: the drain below writes whatever is queued.
            biased;
            () = &mut stop => break,
            got = queue.recv() => match got {
                None => return,
                Some(row) => {
                    batch.push(row);
                    fill(&mut queue, &mut batch);
                    flush(&op, &mut batch).await;
                }
            },
        }
    }
    // Shutting down: no new rows, write the rest.
    queue.close();
    while let Some(row) = queue.recv().await {
        batch.push(row);
        fill(&mut queue, &mut batch);
        flush(&op, &mut batch).await;
    }
}

fn fill(queue: &mut CallQueue, batch: &mut Vec<(TenantId, CallEntry)>) {
    while batch.len() < CALL_BATCH {
        match queue.try_recv() {
            Ok(row) => batch.push(row),
            Err(_) => break,
        }
    }
}

async fn flush(op: &OperatorStore, batch: &mut Vec<(TenantId, CallEntry)>) {
    if let Err(e) = op.insert_calls(batch).await {
        // One bad row (say, its project was just deleted) fails the whole
        // statement: write the rest one by one.
        tracing::warn!(error = %e, rows = batch.len(), "call batch failed; writing rows singly");
        for row in batch.iter() {
            if let Err(e) = op.insert_calls(std::slice::from_ref(row)).await {
                tracing::warn!(error = %e, project = %row.1.project_id, "call left out of the log");
            }
        }
    }
    batch.clear();
}
