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

#[test]
fn method_allowed_needs_both_layers() {
    // Every ceiling (3 bits) against every choice (3 bits), for each kind.
    for pb in 0..8u8 {
        for cb in 0..8u8 {
            let p = InboundPolicy {
                oauth: pb & 1 != 0,
                external_jwt: pb & 2 != 0,
                api_key: pb & 4 != 0,
                key_max_days: None,
            };
            let c = InboundChoice {
                oauth: cb & 1 != 0,
                external_jwt: cb & 2 != 0,
                api_key: cb & 4 != 0,
            };
            assert_eq!(method_allowed(&p, &c, TokenKind::OAuth), p.oauth && c.oauth);
            assert_eq!(
                method_allowed(&p, &c, TokenKind::ExternalJwt),
                p.external_jwt && c.external_jwt
            );
            assert_eq!(
                method_allowed(&p, &c, TokenKind::ApiKey),
                p.api_key && c.api_key
            );
        }
    }
}

#[test]
fn default_inbound_policy_has_keys_off() {
    let p = InboundPolicy::default();
    assert!(p.oauth && p.external_jwt && !p.api_key);
    assert_eq!(p.key_max_days, None);
    let c = InboundChoice::default();
    assert!(c.oauth && c.external_jwt && !c.api_key);
    let a = InboundChoice::all_on();
    assert!(a.oauth && a.external_jwt && a.api_key);
}

#[test]
fn policy_without_inbound_deserializes_to_default() {
    let p: TenantPolicy =
        serde_json::from_str(r#"{"egress":{"mode":"public","hosts":[]}}"#).unwrap();
    assert_eq!(p.inbound, InboundPolicy::default());
    let json = serde_json::to_value(TenantPolicy::default()).unwrap();
    assert!(json.get("inbound").is_some());
}

#[test]
fn key_max_days_out_of_range_is_invalid() {
    for bad in [0u32, 3651] {
        let mut p = TenantPolicy::default();
        p.inbound.key_max_days = Some(bad);
        let e = p.validate().unwrap_err();
        assert!(e.has("inbound.key_max_days"), "{bad}");
    }
    for ok in [1u32, 3650] {
        let mut p = TenantPolicy::default();
        p.inbound.key_max_days = Some(ok);
        assert!(p.validate().is_ok());
    }
}

#[test]
fn reserved_slug_only_refused_for_new_tenants() {
    assert!(validate_new_tenant_slug("api").is_err());
    assert!(validate_tenant_slug("api").is_ok());
    assert!(validate_new_tenant_slug("acme").is_ok());
    assert!(validate_new_tenant_slug("Bad Slug").is_err());
}
