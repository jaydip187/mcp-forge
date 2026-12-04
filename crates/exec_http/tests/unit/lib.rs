use super::*;

#[test]
fn base64_matches_rfc4648() {
    for (i, o) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foobar", "Zm9vYmFy"),
    ] {
        assert_eq!(base64_encode(i.as_bytes()), o);
    }
}

#[test]
fn redaction_covers_encoded_forms() {
    let s = redact_all("a=s3cr+t b=s3cr%2Bt", &["s3cr+t".into()]);
    assert_eq!(s, "a=[REDACTED] b=[REDACTED]");
}

#[test]
fn redirect_to_private_literal_refused_when_blocking() {
    let block = egress::EgressPolicy {
        block_private: true,
    };
    let next = Url::parse("http://10.0.0.1/admin").unwrap();
    assert!(redirect_allowed(Some("api.example.com"), &next, block).is_err());
    // Same-host rule unchanged: a different host is not followed.
    let other = Url::parse("https://other.example.com/").unwrap();
    assert_eq!(
        redirect_allowed(Some("api.example.com"), &other, block),
        Ok(false)
    );
    let same = Url::parse("https://api.example.com/v2").unwrap();
    assert_eq!(
        redirect_allowed(Some("api.example.com"), &same, block),
        Ok(true)
    );
    // Without blocking, a same-host private literal is still followed.
    let lit = Url::parse("http://10.0.0.1/b").unwrap();
    assert_eq!(
        redirect_allowed(Some("10.0.0.1"), &lit, egress::EgressPolicy::default()),
        Ok(true)
    );
}
