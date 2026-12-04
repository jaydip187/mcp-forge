use super::*;

#[test]
fn forbidden_ranges() {
    for ip in [
        "0.0.0.1",
        "10.1.2.3",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.8",
        "192.168.1.1",
        "198.18.0.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fc00::1",
        "fd00:ec2::254",
        "fe80::1",
        "ff02::1",
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
        "64:ff9b::a00:1",
    ] {
        assert!(
            is_forbidden(ip.parse().unwrap()),
            "{ip} should be forbidden"
        );
    }
    for ip in [
        "8.8.8.8",
        "1.1.1.1",
        "172.32.0.1",
        "100.128.0.1",
        "2606:4700::1111",
        "64:ff9b::808:808",
    ] {
        assert!(!is_forbidden(ip.parse().unwrap()), "{ip} should be allowed");
    }
}

#[test]
fn literal_hosts_checked_only_when_blocking() {
    let block = EgressPolicy {
        block_private: true,
    };
    let u = reqwest::Url::parse("http://169.254.169.254/latest").unwrap();
    assert!(check_url(&u, block).is_err());
    assert!(check_url(&u, EgressPolicy::default()).is_ok());
    let v6 = reqwest::Url::parse("http://[::1]:8080/").unwrap();
    assert!(check_url(&v6, block).is_err());
    // Names are checked after DNS, by the resolver.
    let n = reqwest::Url::parse("https://example.com/").unwrap();
    assert!(check_url(&n, block).is_ok());
}

#[test]
fn check_url_message_names_the_address() {
    let block = EgressPolicy {
        block_private: true,
    };
    let u = reqwest::Url::parse("http://10.0.0.5/").unwrap();
    let e = check_url(&u, block).unwrap_err();
    assert!(e.contains("not allowed") && e.contains("10.0.0.5"), "{e}");
}
