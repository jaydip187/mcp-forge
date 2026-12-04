use super::*;

#[test]
fn policy_defaults_lock_everything_down() {
    let p = TenantPolicy::default();
    assert_eq!(p.egress.mode, EgressMode::Public);
    assert!(p.egress.hosts.is_empty());
    assert!(!p.capabilities.db_connections);
    assert!(!p.capabilities.curated_write);
    assert!(!p.capabilities.run_sql);
    let l = p.limits;
    assert_eq!(
        (
            l.max_timeout_ms,
            l.max_response_bytes,
            l.requests_per_sec,
            l.burst
        ),
        (30_000, 5_242_880, 20, 40)
    );
    assert_eq!((l.concurrent_calls, l.tool_calls_per_min), (20, 600));
    // An empty JSON object is the default policy.
    let parsed: TenantPolicy = serde_json::from_str("{}").unwrap();
    assert_eq!(parsed, TenantPolicy::default());
}

#[test]
fn limits_validate_rejects_zero_and_oversize_bytes() {
    assert!(Limits::default().validate().is_ok());
    let zero = Limits {
        burst: 0,
        ..Limits::default()
    };
    let e = zero.validate().unwrap_err();
    assert!(e.errors.iter().any(|f| f.field == "limits.burst"), "{e:?}");
    let big = Limits {
        max_response_bytes: 5_242_881,
        ..Limits::default()
    };
    assert!(big.validate().is_err());
}

#[test]
fn tenant_slug_rules() {
    assert!(validate_tenant_slug("acme").is_ok());
    assert!(validate_tenant_slug("acme-eu-2").is_ok());
    for bad in ["", "a.b", "Acme", "-a", "a--b"] {
        assert!(validate_tenant_slug(bad).is_err(), "{bad}");
    }
}

#[test]
fn status_serializes_snake_case() {
    assert_eq!(
        serde_json::to_value(TenantStatus::Suspended).unwrap(),
        serde_json::json!("suspended")
    );
    assert_eq!(TenantStatus::Deleting.as_str(), "deleting");
    assert_eq!(
        "active".parse::<TenantStatus>().unwrap(),
        TenantStatus::Active
    );
}
