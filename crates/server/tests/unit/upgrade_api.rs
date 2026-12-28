use super::*;

#[tokio::test]
async fn a_crashed_upgrade_has_failed() {
    let up = Upgrades::default();
    up.lock().phase = Phase::Running;
    for (id, status) in [
        (StepId::Check, StepStatus::Done),
        (StepId::Tenant, StepStatus::Running),
    ] {
        up.record(StepState {
            id,
            status,
            message: None,
        });
    }
    // What it had made when it crashed can be cleaned up.
    let made = Mutex::new(Created {
        roles: true,
        database: true,
        kek: false,
    });
    finish(&up, &made, async {
        tokio::task::yield_now().await;
        panic!("a bug")
    })
    .await;
    let g = up.lock();
    assert_eq!(g.phase, Phase::Failed);
    assert_eq!(g.created, *made.lock().unwrap());
    assert_eq!(g.steps[0].status, StepStatus::Done);
    assert_eq!(g.steps[1].status, StepStatus::Failed);
    let message = g.steps[1].message.as_deref().unwrap();
    assert!(
        message.starts_with("Something went wrong. Reference "),
        "{message}"
    );
}
