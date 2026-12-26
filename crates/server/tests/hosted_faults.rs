//! Hosted mode: an internal error names its reference everywhere it shows.

mod hosted_common;

use hosted_common::{Hosted, BASE, BOOT};
use reqwest::Method;
use serde_json::{json, Value};

#[tokio::test]
async fn internal_errors_name_their_reference() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = format!("f{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let refused = h
        .http(BASE)
        .get(h.url(BASE, "/operator/v1/tenants/nobody"))
        .bearer_auth(BOOT)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 404);
    assert!(!refused.headers().contains_key("x-error-reference"));

    // Without its database every lookup is an internal error.
    forge_store::pg_test::operator_pool(&h.state.store)
        .close()
        .await;
    let mut seen = std::collections::HashSet::new();
    for path in [
        "/operator/v1/tenants".to_owned(),
        format!("/t/{t}/mcp/shop"),
        format!("/t/{t}/portal/api/session"),
    ] {
        let r = h
            .http(BASE)
            .get(h.url(BASE, &path))
            .bearer_auth(BOOT)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 500, "{path}");
        let header = r.headers()["x-error-reference"]
            .to_str()
            .unwrap()
            .to_owned();
        let body: Value = r.json().await.unwrap();
        assert_eq!(
            body["error"]["reference"],
            header.as_str(),
            "{path}: {body}"
        );
        assert_eq!(
            body["error"]["message"],
            format!("Something went wrong. Reference {header}."),
            "{path}"
        );
        assert!(seen.insert(header), "a reference was used twice");
    }
}
