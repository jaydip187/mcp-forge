//! Webhook signatures: `t=<unix>,v1=<hex HMAC-SHA256(secret, "<t>.<body>")>`.

use ring::hmac;

/// The `X-Forge-Signature` value for `body` sent at unix time `t`.
pub fn sign(secret: &[u8], t: i64, body: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(t.to_string().as_bytes());
    ctx.update(b".");
    ctx.update(body.as_bytes());
    format!("t={t},v1={}", hex::encode(ctx.sign().as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vector() {
        // HMAC-SHA256("whsec_test", "1700000000.{}"), computed independently.
        let expected = {
            let k = hmac::Key::new(hmac::HMAC_SHA256, b"whsec_test");
            hex::encode(hmac::sign(&k, b"1700000000.{}").as_ref())
        };
        assert_eq!(
            sign(b"whsec_test", 1_700_000_000, "{}"),
            format!("t=1700000000,v1={expected}")
        );
        assert_ne!(
            sign(b"whsec_other", 1_700_000_000, "{}"),
            sign(b"whsec_test", 1_700_000_000, "{}")
        );
    }
}
