use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

#[tokio::test]
async fn a_crashed_rollout_can_start_again() {
    let (rollouts, id, runs) = (Rollouts::default(), Uuid::new_v4(), AtomicUsize::new(0));
    assert!(rollouts.begin(id));
    // A new version comes out while the first run is crashing.
    assert!(!rollouts.begin(id));
    passes(&rollouts, id, || async {
        if runs.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("the first run crashes");
        }
        Ok::<_, StoreError>(())
    })
    .await;
    assert_eq!(
        runs.load(Ordering::SeqCst),
        2,
        "the pass asked for still runs"
    );
    assert!(!rollouts.is_running(id));
    assert!(rollouts.begin(id));
}
