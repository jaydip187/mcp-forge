use super::*;

const HOUR: StdDuration = StdDuration::from_secs(3600);

/// How many fetches an hour the counters leave to one caller.
fn an_hour(counted: &[Counted]) -> u32 {
    counted
        .iter()
        .map(|(_, (max, window))| max * u32::try_from(HOUR.as_secs() / window.as_secs()).unwrap())
        .min()
        .unwrap()
}

#[test]
fn one_caller_cant_use_up_everyones_fetches() {
    let someone = Some("203.0.113.5".parse().unwrap());
    let tenant = || ("doc-tenant:x".to_owned(), (100, HOUR));
    assert!(an_hour(&fetch_counters(someone, tenant())) <= 50);
    let server = || ("doc-server".to_owned(), (60, StdDuration::from_secs(60)));
    assert!(an_hour(&fetch_counters(someone, server())) <= 60 * 60 / 2);
    // Everyone behind a proxy on this machine comes from its address.
    for ip in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
        let here = Some(ip.parse().unwrap());
        assert_eq!(an_hour(&fetch_counters(here, tenant())), 100, "{ip}");
    }
    assert_eq!(an_hour(&fetch_counters(None, tenant())), 100);
}
