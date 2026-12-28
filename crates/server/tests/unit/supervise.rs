use super::*;

const fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[test]
fn a_normal_stop_stops_both() {
    assert_eq!(
        History::default().next_step(Exit::Normal, true, s(5)),
        Step::Stop(Reason::Normal)
    );
    assert_eq!(
        History::default().next_step(Exit::Normal, false, s(5)),
        Step::Stop(Reason::Normal)
    );
}

#[test]
fn a_first_start_that_never_listens_is_not_retried() {
    let mut h = History::default();
    assert_eq!(
        h.next_step(Exit::Crash, false, s(1)),
        Step::Stop(Reason::NeverStarted)
    );
}

#[test]
fn crashes_wait_longer_each_time_then_it_gives_up() {
    let mut h = History::default();
    let steps: Vec<Step> = (1..=5)
        .map(|i| h.next_step(Exit::Crash, true, s(i * 60)))
        .collect();
    assert_eq!(
        steps,
        [
            Step::Restart(s(2)),
            Step::Restart(s(5)),
            Step::Restart(s(15)),
            Step::Restart(s(30)),
            Step::Stop(Reason::TooManyCrashes),
        ]
    );
}

#[test]
fn a_restart_that_never_listens_counts_as_a_crash() {
    let mut h = History::default();
    assert_eq!(h.next_step(Exit::Crash, true, s(1)), Step::Restart(s(2)));
    assert_eq!(h.next_step(Exit::Crash, false, s(4)), Step::Restart(s(5)));
}

#[test]
fn old_crashes_are_forgotten() {
    let mut h = History::default();
    for i in 0..20 {
        // Never five within ten minutes.
        let step = h.next_step(Exit::Crash, true, s(i * 200));
        assert!(matches!(step, Step::Restart(_)), "crash {i}: {step:?}");
    }
    assert_eq!(
        h.next_step(Exit::Crash, true, s(100_000)),
        Step::Restart(s(2))
    );
}

#[test]
fn a_restart_the_server_asked_for_is_at_once_and_no_crash() {
    let mut h = History::default();
    for _ in 0..10 {
        assert_eq!(h.next_step(Exit::Restart, true, s(1)), Step::Restart(s(0)));
    }
    assert_eq!(h.next_step(Exit::Crash, true, s(2)), Step::Restart(s(2)));
}

#[test]
fn exit_codes_are_read() {
    assert_eq!(Exit::of(Some(0)), Exit::Normal);
    assert_eq!(Exit::of(Some(RESTART_CODE)), Exit::Restart);
    assert_eq!(Exit::of(Some(1)), Exit::Crash);
    assert_eq!(Exit::of(None), Exit::Crash);
}

/// The child here succeeds only if it reads the word before its input ends.
#[tokio::test]
async fn a_stop_reaches_the_child_while_it_is_watched() {
    let find = if cfg!(windows) { "findstr" } else { "grep" };
    let mut child = Command::new(find)
        .arg(STOP)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let stop = tokio::time::sleep(Duration::from_millis(100));
    let run = wait_or_stop(&mut child, stop);
    let (status, stopping) = tokio::time::timeout(s(20), run).await.expect("it ends");
    assert!(stopping, "it ended before it was asked to");
    assert_eq!(status.unwrap().code(), Some(0));
}
