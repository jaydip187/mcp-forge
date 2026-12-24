//! A KEK change: tenant keys wrapped by the old KEK are rewrapped.

mod hosted_common;

use hosted_common::Hosted;
use reqwest::Method;
use serde_json::json;

fn kek(byte: &str) -> tempfile::NamedTempFile {
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), byte.repeat(32)).unwrap();
    f
}

fn local(f: &tempfile::NamedTempFile) -> String {
    format!("local:{}", f.path().display())
}

#[tokio::test]
async fn kek_change_rewraps_tenants() {
    let (a, b) = (kek("a1"), kek("b2"));
    let a_spec = local(&a);
    let Some(old) = Hosted::start_args(env!("CARGO_CRATE_NAME"), true, None, |args| {
        args.kms = Some(a_spec)
    })
    .await
    else {
        return;
    };
    let t = old
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": "acme", "name": "Acme" }),
        )
        .await;
    let tid = forge_core::TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let key_before = old.state.deks.get(tid).await.unwrap();
    // A webhook endpoint: its signing secret is wrapped by the KEK too.
    let hook = old
        .ok(
            Method::POST,
            "/webhooks",
            json!({ "url": "http://127.0.0.1:9/hook", "events": ["*"] }),
        )
        .await;
    let hook_secret = hook["secret"].as_str().unwrap().to_owned();
    // A project's user check: the same.
    let (wrapped, kek_id) = old.state.deks.provider().wrap(b"check").await.unwrap();
    let input = forge_core::ProjectInput {
        name: "Checked".into(),
        slug: None,
    };
    let ts = old.state.store.tenant(tid);
    let checked = ts.create_project(&input).await.unwrap().id;
    let op = old.state.store.operator();
    op.save_user_check(tid, checked, "https://a.example", (&wrapped, &kek_id))
        .await
        .unwrap();
    // An identity signing key, made on first use.
    let jwks_before = old.state.signer.jwks().await.unwrap();

    // The new KEK, with the old one kept for unwrapping.
    let (b_spec, a_prev) = (local(&b), local(&a));
    let new = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, move |args| {
        args.kms = Some(b_spec);
        args.kms_previous = vec![a_prev];
    })
    .await
    .unwrap();
    let (rewrapped, failed) = mcp_forge::hosted::jobs::rewrap_keys(&new.state)
        .await
        .unwrap();
    assert_eq!(
        (rewrapped, failed),
        (4, 0),
        "the tenant key, the signing key, the webhook and the user check secret"
    );
    let (_, kek_id) = new
        .state
        .store
        .operator()
        .tenant_data_key(tid)
        .await
        .unwrap();
    let (_, current) = new.state.deks.provider().wrap(&[0; 32]).await.unwrap();
    assert_eq!(kek_id, current);
    // Nothing left to do.
    assert_eq!(
        mcp_forge::hosted::jobs::rewrap_keys(&new.state)
            .await
            .unwrap(),
        (0, 0)
    );

    // A node with only the new KEK opens the same data key.
    let b_only = local(&b);
    let only_new = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, move |args| {
        args.kms = Some(b_only)
    })
    .await
    .unwrap();
    let key_after = only_new.state.deks.get(tid).await.unwrap();
    assert_eq!(&key_before[..], &key_after[..]);
    let secrets = only_new
        .state
        .store
        .operator()
        .webhook_secrets()
        .await
        .unwrap();
    assert_eq!(secrets.len(), 1);
    let (_, wrapped, kek_id) = &secrets[0];
    let plain = only_new
        .state
        .deks
        .provider()
        .unwrap(wrapped, kek_id)
        .await
        .expect("the webhook secret opens with the new KEK alone");
    assert_eq!(&plain[..], hook_secret.as_bytes());
    let check = only_new
        .state
        .store
        .operator()
        .user_check(tid, checked)
        .await;
    let check = check.unwrap().unwrap();
    let provider = only_new.state.deks.provider();
    let plain = provider
        .unwrap(&check.secret_wrapped, &check.secret_kek)
        .await
        .expect("the user check secret opens with the new KEK alone");
    assert_eq!(&plain[..], b"check");
    // The new node signs with the same key.
    assert_eq!(only_new.state.signer.jwks().await.unwrap(), jwks_before);
    let claims = forge_core::AssertionClaims {
        audience: "a".into(),
        ttl_secs: 60,
        subject: "s".into(),
        email: None,
        login: None,
        tenant: "acme".into(),
        tenant_id: tid.0,
        project: "p".into(),
        tool: "t".into(),
    };
    forge_core::IdentitySigner::assertion(only_new.state.signer.as_ref(), &claims)
        .await
        .expect("signs with the rewrapped key");
}
