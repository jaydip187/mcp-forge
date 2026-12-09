//! Sealed secrets on the Postgres store: per-tenant, rotated, never shown.
#![cfg(feature = "pg")]

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use forge_core::{AuthConfigInput, ProjectInput, SecretCtx, SecretRef, SecretResolver, TenantId};
use forge_exec_http::HttpExecutor;
use forge_hosted::dek::DekCache;
use forge_hosted::keys::LocalKek;
use forge_hosted::secrets::{SealedSecretResolver, SecretPolicy};
use forge_store::{pg_test, NewTenant, Store};
use serde_json::json;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const NAME: &str = env!("CARGO_CRATE_NAME");

struct Env {
    store: Store,
    deks: Arc<DekCache>,
    resolver: SealedSecretResolver,
    _kek_file: tempfile::NamedTempFile,
}

async fn env() -> Option<Env> {
    let store = pg_test::store(NAME).await?;
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), hex_key()).unwrap();
    let kek = Arc::new(LocalKek::from_file(f.path()).unwrap());
    let deks = Arc::new(DekCache::new(
        kek,
        store.operator(),
        Duration::from_secs(600),
    ));
    let resolver = SealedSecretResolver::new(store.clone(), deks.clone());
    Some(Env {
        store,
        deks,
        resolver,
        _kek_file: f,
    })
}

fn hex_key() -> String {
    "4a".repeat(32)
}

/// A tenant with a real wrapped data key and one project.
async fn tenant(e: &Env) -> (TenantId, Uuid) {
    let slug = format!("s{}", &Uuid::new_v4().simple().to_string()[..12]);
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), hex_key()).unwrap();
    let kek = LocalKek::from_file(f.path()).unwrap();
    let deks = DekCache::new(Arc::new(kek), e.store.operator(), Duration::from_secs(1));
    let (wrapped, kek_id) = deks.new_wrapped_key().await.unwrap();
    let t = e
        .store
        .operator()
        .create_tenant(
            &NewTenant {
                slug: slug.clone(),
                name: slug,
                external_ref: None,
                policy: Default::default(),
                subdomain_enabled: true,
                inbound_choice: forge_core::InboundChoice::default(),
            },
            &wrapped,
            &kek_id,
        )
        .await
        .unwrap();
    let p = e
        .store
        .tenant(t.id)
        .create_project(&ProjectInput {
            name: "CRM".into(),
            slug: None,
        })
        .await
        .unwrap();
    (t.id, p.id)
}

fn sealed(name: &str) -> SecretRef {
    SecretRef::parse(&format!("sealed:{name}")).unwrap()
}

#[tokio::test]
async fn resolver_reads_own_tenant_only() {
    let Some(e) = env().await else { return };
    let (a, pa) = tenant(&e).await;
    let (b, pb) = tenant(&e).await;
    e.resolver.put(a, "api", "alpha-value", None).await.unwrap();
    e.resolver.put(b, "api", "bravo-value", None).await.unwrap();
    let r = sealed("api");
    let got_a = e
        .resolver
        .resolve(&SecretCtx { project_id: pa }, &r)
        .await
        .unwrap();
    let got_b = e
        .resolver
        .resolve(&SecretCtx { project_id: pb }, &r)
        .await
        .unwrap();
    assert_eq!(
        (got_a.as_str(), got_b.as_str()),
        ("alpha-value", "bravo-value")
    );
    // The stored bytes aren't the value.
    let row = e
        .store
        .tenant(a)
        .active_secret("api")
        .await
        .unwrap()
        .unwrap();
    assert!(!String::from_utf8_lossy(&row.ciphertext).contains("alpha-value"));
    // A newer version wins.
    assert_eq!(e.resolver.put(a, "api", "alpha-2", None).await.unwrap(), 2);
    let got = e
        .resolver
        .resolve(&SecretCtx { project_id: pa }, &r)
        .await
        .unwrap();
    assert_eq!(got, "alpha-2");
}

#[tokio::test]
async fn unset_secret_message() {
    let Some(e) = env().await else { return };
    let (_, p) = tenant(&e).await;
    let err = e
        .resolver
        .resolve(&SecretCtx { project_id: p }, &sealed("missing"))
        .await
        .unwrap_err();
    assert_eq!(err, "secret missing isn't set");
}

#[tokio::test]
async fn non_sealed_refs_rejected() {
    let Some(e) = env().await else { return };
    let (_, p) = tenant(&e).await;
    std::env::set_var("FORGE_TEST_LEAK", "operator-secret");
    for r in ["env:FORGE_TEST_LEAK", "keyring:x"] {
        let r = SecretRef::parse(r).unwrap();
        let err = e
            .resolver
            .resolve(&SecretCtx { project_id: p }, &r)
            .await
            .unwrap_err();
        assert_eq!(err, "only sealed: secrets are allowed in hosted mode");
        assert!(SecretPolicy::check_ref(&r).is_err());
    }
    assert!(SecretPolicy::check_ref(&sealed("x")).is_ok());
}

#[tokio::test]
async fn secret_values_not_in_debug() {
    let Some(e) = env().await else { return };
    let (t, _) = tenant(&e).await;
    e.resolver
        .put(t, "dbg", "plain-text-value", None)
        .await
        .unwrap();
    let ts = e.store.tenant(t);
    let row = ts.active_secret("dbg").await.unwrap().unwrap();
    let listed = ts.list_secrets().await.unwrap();
    for s in [
        format!("{row:?}"),
        format!("{listed:?}"),
        format!("{:?}", e.resolver),
    ] {
        assert!(!s.contains("plain-text-value"), "{s}");
    }
    assert_eq!(listed[0].name, "dbg");
}

#[tokio::test]
async fn rotation_invalidates_cached_token() {
    let Some(e) = env().await else { return };
    let (t, p) = tenant(&e).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({ "access_token": "tok", "token_type": "bearer", "expires_in": 3600 }),
        ))
        .mount(&server)
        .await;
    let ts = e.store.tenant(t);
    let input: AuthConfigInput = serde_json::from_value(json!({
        "name": "svc",
        "kind": {
            "type": "oauth2_client_credentials",
            "token_url": format!("{}/token", server.uri()),
            "client_id": "id"
        },
        "secret_ref": "sealed:cs"
    }))
    .unwrap();
    let cfg = ts.create_auth_config(p, &input).await.unwrap();
    e.resolver.put(t, "cs", "first-secret", None).await.unwrap();
    let exec = HttpExecutor::new(Arc::new(e.resolver.clone()));
    exec.client_credentials_token(&cfg).await.unwrap();
    e.resolver
        .put(t, "cs", "second-secret", None)
        .await
        .unwrap();
    // Whoever serves the tool reads the config again: it has changed.
    let cfg2 = ts.get_auth_config(p, cfg.id).await.unwrap();
    assert!(cfg2.updated_at > cfg.updated_at);
    exec.client_credentials_token(&cfg2).await.unwrap();
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2, "the rotated secret must fetch a new token");
    let last = &reqs[1];
    let body = String::from_utf8_lossy(&last.body).into_owned();
    let basic = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("id:second-secret")
    );
    let auth = last
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        body.contains("second-secret") || auth == basic,
        "body {body:?} auth {auth:?}"
    );
}

#[tokio::test]
async fn tokens_are_per_person() {
    use forge_store::{OAuthToken, TokenVault as _};
    let Some(e) = env().await else { return };
    let (t, p) = tenant(&e).await;
    let ts = e.store.tenant(t);
    let cfg = ts
        .create_auth_config(
            p,
            &AuthConfigInput {
                name: "gh".into(),
                kind: forge_core::AuthKind::OAuth2AuthorizationCode {
                    auth_url: "https://gh.test/authorize".into(),
                    token_url: "https://gh.test/token".into(),
                    client_id: "client".into(),
                    scopes: vec![],
                    client_auth: Default::default(),
                },
                secret_ref: sealed("gh"),
            },
        )
        .await
        .unwrap();
    let vault = forge_hosted::tokens::PersonTokens::new(e.deks.clone());
    assert!(vault.per_person());
    let (alice, bob) = (Uuid::new_v4(), Uuid::new_v4());
    let at = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    let tok = OAuthToken {
        access_token: "alice-access".into(),
        refresh_token: Some("alice-refresh".into()),
        expires_at: Some(at),
        scope: Some("repo".into()),
        connected_at: at,
        connected_by: Some("alice@acme.test".into()),
    };
    vault.put(&ts, cfg.id, Some(alice), &tok).await.unwrap();
    assert_eq!(
        vault.get(&ts, cfg.id, Some(alice)).await.unwrap(),
        Some(tok.clone())
    );
    assert_eq!(vault.get(&ts, cfg.id, Some(bob)).await.unwrap(), None);
    assert_eq!(vault.get(&ts, cfg.id, None).await.unwrap(), None);
    // Bob's own connection doesn't touch Alice's.
    let bobs = OAuthToken {
        access_token: "bob-access".into(),
        refresh_token: None,
        ..tok.clone()
    };
    vault.put(&ts, cfg.id, Some(bob), &bobs).await.unwrap();
    assert_eq!(
        vault.get(&ts, cfg.id, Some(alice)).await.unwrap(),
        Some(tok.clone())
    );
    assert_eq!(vault.get(&ts, cfg.id, Some(bob)).await.unwrap(), Some(bobs));
    // Stored sealed, never in clear.
    let row = ts.person_token(cfg.id, alice).await.unwrap().unwrap();
    let clear = b"alice-access";
    assert!(!row.access.windows(clear.len()).any(|w| w == clear));
    vault.delete(&ts, cfg.id, Some(alice)).await.unwrap();
    assert_eq!(vault.get(&ts, cfg.id, Some(alice)).await.unwrap(), None);
    assert!(vault.get(&ts, cfg.id, Some(bob)).await.unwrap().is_some());
}
