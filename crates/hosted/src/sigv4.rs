//! AWS Signature Version 4 for a JSON POST (enough for KMS). Hand-written:
//! the aws-sigv4 crate needs a newer Rust than this project's floor.

use ring::digest::{digest, SHA256};
use ring::hmac;

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    hex::encode(digest(&SHA256, data))
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data.as_bytes())
        .as_ref()
        .to_vec()
}

/// The hex signature of `canonical_request` at `amz_date`
/// (`YYYYMMDDTHHMMSSZ`).
pub(crate) fn signature(
    secret: &str,
    amz_date: &str,
    region: &str,
    service: &str,
    canonical_request: &str,
) -> String {
    let date = &amz_date[..8];
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );
    let k = hmac(format!("AWS4{secret}").as_bytes(), date);
    let k = hmac(&k, region);
    let k = hmac(&k, service);
    let k = hmac(&k, "aws4_request");
    hex::encode(hmac(&k, &to_sign))
}

pub(crate) struct Credentials {
    pub access_key: String,
    pub secret_key: String,
    pub session_token: Option<String>,
}

/// A JSON `POST /` to sign.
pub(crate) struct PostRequest<'a> {
    pub region: &'a str,
    pub service: &'a str,
    pub host: &'a str,
    pub target: &'a str,
    pub content_type: &'a str,
    pub body: &'a [u8],
    /// `YYYYMMDDTHHMMSSZ`
    pub amz_date: &'a str,
}

/// Headers to add to the request.
pub(crate) fn sign_post(creds: &Credentials, r: &PostRequest<'_>) -> Vec<(&'static str, String)> {
    let PostRequest {
        region,
        service,
        host,
        target,
        content_type,
        body,
        amz_date,
    } = *r;
    let payload = sha256_hex(body);
    let mut headers: Vec<(&str, String)> = vec![
        ("content-type", content_type.to_owned()),
        ("host", host.to_owned()),
        ("x-amz-date", amz_date.to_owned()),
    ];
    if let Some(t) = &creds.session_token {
        headers.push(("x-amz-security-token", t.clone()));
    }
    headers.push(("x-amz-target", target.to_owned()));
    let signed: Vec<&str> = headers.iter().map(|(k, _)| *k).collect();
    let signed = signed.join(";");
    let canonical_headers: String = headers
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect();
    let creq = format!("POST\n/\n\n{canonical_headers}\n{signed}\n{payload}");
    let sig = signature(&creds.secret_key, amz_date, region, service, &creq);
    let auth = format!(
        "AWS4-HMAC-SHA256 Credential={}/{}/{region}/{service}/aws4_request, SignedHeaders={signed}, Signature={sig}",
        creds.access_key,
        &amz_date[..8]
    );
    let mut out: Vec<(&'static str, String)> = vec![
        ("x-amz-date", amz_date.to_owned()),
        ("x-amz-target", target.to_owned()),
        ("authorization", auth),
    ];
    if let Some(t) = &creds.session_token {
        out.push(("x-amz-security-token", t.clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AWS's documented example (IAM ListUsers, 2015-08-30).
    #[test]
    fn matches_aws_documented_signature() {
        let creq = "GET\n/\nAction=ListUsers&Version=2010-05-08\n\
content-type:application/x-www-form-urlencoded; charset=utf-8\n\
host:iam.amazonaws.com\nx-amz-date:20150830T123600Z\n\n\
content-type;host;x-amz-date\n\
e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(
            signature(
                "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
                "20150830T123600Z",
                "us-east-1",
                "iam",
                creq
            ),
            "5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
        );
    }
}
