//! Sealed secrets on the Postgres store: per-tenant, rotated, never shown.
#![cfg(feature = "pg")]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use forge_core::{
    AuthConfigInput, ProjectInput, SecretCtx, SecretOwner, SecretRef, SecretResolver, TenantId,
    WAITING_ON_PROVIDER,
};
use forge_exec_http::HttpExecutor;
use forge_hosted::dek::DekCache;
use forge_hosted::keys::LocalKek;
use forge_hosted::ownership::{SecretChoice, MAX_SECRET_BYTES};
use forge_hosted::rotation::RotateError;
use forge_hosted::secrets::{SealedSecretResolver, SecretPolicy};
use forge_store::{pg_test, NewTenant, SecretOwners, SecretPlace, Store, StoreError};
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

use SecretOwner::{Operator, Tenant};

/// Another project of `t`.
async fn project(e: &Env, t: TenantId, name: &str) -> Uuid {
    let input = ProjectInput {
        name: name.into(),
        slug: None,
    };
    e.store.tenant(t).create_project(&input).await.unwrap().id
}

fn choice(body: serde_json::Value) -> SecretChoice {
    serde_json::from_value(body).unwrap()
}

/// Makes `KEY` the operator's in `p`, with `value` when given.
async fn take(e: &Env, t: TenantId, p: Uuid, value: Option<&str>) {
    let c = choice(json!({ "secrets": { "KEY": { "owner": "operator", "value": value } } }));
    e.resolver.save_choice(t, p, &c, "ops").await.unwrap();
}

async fn resolve(e: &Env, project_id: Uuid) -> Result<String, String> {
    e.resolver
        .resolve(&SecretCtx { project_id }, &sealed("KEY"))
        .await
}

#[tokio::test]
async fn each_project_gets_its_owners_value() {
    let Some(e) = env().await else { return };
    let (t, a) = tenant(&e).await;
    let b = project(&e, t, "Billing").await;
    e.resolver
        .put(t, "KEY", "tenant-value", None)
        .await
        .unwrap();
    take(&e, t, a, Some("operator-value")).await;
    assert_eq!(resolve(&e, a).await.unwrap(), "operator-value");
    assert_eq!(resolve(&e, b).await.unwrap(), "tenant-value");
    // The stored bytes aren't the value.
    let row = e
        .store
        .tenant(t)
        .active_secret_in(forge_store::SecretPlace::Project(a), "KEY")
        .await
        .unwrap()
        .unwrap();
    assert!(!String::from_utf8_lossy(&row.ciphertext).contains("operator-value"));
}

#[tokio::test]
async fn no_fallback_either_way() {
    let Some(e) = env().await else { return };
    let (t, a) = tenant(&e).await;
    let b = project(&e, t, "Billing").await;
    e.resolver
        .put(t, "KEY", "tenant-value", None)
        .await
        .unwrap();
    take(&e, t, a, None).await;
    assert_eq!(resolve(&e, a).await.unwrap_err(), WAITING_ON_PROVIDER);

    e.store.tenant(t).delete_secret("KEY").await.unwrap();
    e.resolver
        .put_operator(t, a, "KEY", "operator-value", "ops")
        .await
        .unwrap();
    assert_eq!(resolve(&e, b).await.unwrap_err(), "secret KEY isn't set");
}

#[tokio::test]
async fn unopenable_operator_value_isnt_named() {
    let Some(e) = env().await else { return };
    let (t, a) = tenant(&e).await;
    let b = project(&e, t, "Billing").await;
    e.resolver
        .put(t, "KEY", "tenant-value", None)
        .await
        .unwrap();
    take(&e, t, a, Some("operator-value")).await;
    for place in [SecretPlace::Tenant, SecretPlace::Project(a)] {
        let ts = e.store.tenant(t);
        ts.put_secret_in(place, "KEY", |_, _| b"junk".to_vec(), None)
            .await
            .unwrap();
    }
    assert_eq!(resolve(&e, a).await.unwrap_err(), WAITING_ON_PROVIDER);
    // The tenant still reads which of its own secrets it is.
    let theirs = resolve(&e, b).await.unwrap_err();
    assert!(theirs.starts_with("secret KEY: "), "{theirs}");
}

#[tokio::test]
async fn restore_operator_value() {
    let Some(e) = env().await else { return };
    let (t, p) = tenant(&e).await;
    let r = e.resolver.put_operator(t, p, "KEY", "v1", "ops").await;
    assert!(
        matches!(r, Err(RotateError::Store(StoreError::Conflict(_)))),
        "{r:?}"
    );
    take(&e, t, p, None).await;
    let restore = || e.resolver.restore_operator(t, p, "KEY", "ops");
    assert_eq!(restore().await.unwrap(), None);
    for (value, version) in [("v1", 1), ("v2", 2)] {
        let got = e.resolver.put_operator(t, p, "KEY", value, "ops").await;
        assert_eq!(got.unwrap(), version);
    }
    assert_eq!(restore().await.unwrap(), Some(3));
    assert_eq!(resolve(&e, p).await.unwrap(), "v1");
}

#[tokio::test]
async fn hides_details_only_for_operator_owned() {
    let Some(e) = env().await else { return };
    let (t, a) = tenant(&e).await;
    let b = project(&e, t, "Billing").await;
    take(&e, t, a, None).await;
    let key = sealed("KEY");
    let hides = |project_id| {
        let (resolver, key) = (&e.resolver, &key);
        async move { resolver.hides_details(&SecretCtx { project_id }, key).await }
    };
    assert!(hides(a).await);
    assert!(!hides(b).await);
    // Who owns it can't be told: say no more than needed.
    assert!(hides(Uuid::new_v4()).await);
}

#[test]
fn choice_rules() {
    let none = choice(json!({}));
    assert!(none.is_empty() && !none.has_values());
    let none = none.for_share();
    assert!(none.is_empty() && none.new_secret_owner.is_none());

    let empty = choice(json!({ "secrets": {} }));
    assert!(!empty.is_empty());
    assert_eq!(empty.for_share().new_secret_owner, Some(Operator));
    let said = choice(json!({ "secrets": {}, "new_secret_owner": "tenant" }));
    assert_eq!(said.for_share().new_secret_owner, Some(Tenant));
    let only_new = choice(json!({ "new_secret_owner": "operator" }));
    assert!(!only_new.is_empty() && only_new.secrets.is_none());

    let used: BTreeSet<String> = ["MINE", "THEIRS", "BLANK", "BIG", "FULL"]
        .map(String::from)
        .into();
    let good = choice(json!({ "secrets": {
        "MINE": { "owner": "operator", "value": "v" },
        "FULL": { "owner": "operator", "value": "x".repeat(MAX_SECRET_BYTES) },
        "THEIRS": { "owner": "tenant" },
    } }));
    assert!(good.check(&used).is_ok());
    assert!(good.has_values());
    let given: BTreeSet<String> = ["FULL", "MINE"].map(String::from).into();
    assert_eq!(good.given(), given);
    assert!(none.check(&used).is_ok());

    let bad = choice(json!({ "secrets": {
        "NOPE": { "owner": "tenant" },
        "THEIRS": { "owner": "tenant", "value": "v" },
        "BLANK": { "owner": "operator", "value": "" },
        "BIG": { "owner": "operator", "value": "x".repeat(MAX_SECRET_BYTES + 1) },
    } }));
    let errors = bad.check(&used).unwrap_err();
    for field in [
        "secrets.NOPE",
        "secrets.THEIRS.value",
        "secrets.BLANK.value",
        "secrets.BIG.value",
    ] {
        assert!(errors.has(field), "{field}: {errors}");
    }
    assert_eq!(errors.errors.len(), 4, "{errors}");

    let now = SecretOwners {
        new: Operator,
        named: [("OLD".into(), Operator), ("MINE".into(), Tenant)].into(),
    };
    assert_eq!(choice(json!({})).over(&now, &BTreeSet::new()), now);
    let after = good.over(&now, &BTreeSet::new());
    assert_eq!(after.new, Operator);
    assert_eq!(
        (after.of("OLD"), after.of("MINE"), after.of("THEIRS")),
        (Operator, Operator, Tenant)
    );
    // A misspelt field must not silently drop a value.
    let typo = json!({ "secrets": { "A": { "owner": "operator", "vaule": "v" } } });
    assert!(serde_json::from_value::<SecretChoice>(typo).is_err());
}

/// A request body that flattens the choice, as the sharing routes do.
#[derive(serde::Deserialize)]
struct Body {
    name: String,
    #[serde(flatten)]
    choice: SecretChoice,
}

/// The errors from reading `body` in every way a request is read: none of them.
fn read_errors(mut body: serde_json::Value) -> Vec<String> {
    fn error<T>(r: serde_json::Result<T>) -> String {
        match r {
            Ok(_) => panic!("accepted"),
            Err(e) => e.to_string(),
        }
    }
    let direct = [
        error(serde_json::from_str::<SecretChoice>(&body.to_string())),
        error(serde_json::from_value::<SecretChoice>(body.clone())),
    ];
    let mut all = direct.to_vec();
    if let Some(object) = body.as_object_mut() {
        object.insert("name".into(), "n".into());
        all.push(error(serde_json::from_str::<Body>(&body.to_string())));
        all.push(error(serde_json::from_value::<Body>(body)));
    }
    all
}

#[test]
fn request_errors_never_repeat_input() {
    const SECRET: &str = "postgres://bob:pw@db/ledger";
    let pick = |p: serde_json::Value| json!({ "secrets": { "DB_URL": p } });
    for body in [
        pick(json!(SECRET)),
        pick(json!(424_242)),
        pick(json!([SECRET])),
        pick(json!({ "owner": "operator", "value": 424_242 })),
        pick(json!({ "owner": "operator", "value": [SECRET] })),
        pick(json!({ "owner": SECRET })),
        pick(json!({ "owner": 424_242 })),
        pick(json!({ "value": SECRET })),
        pick(json!({ "owner": "operator", SECRET: "x" })),
        pick(json!({ "owner": "operator", "vaule": SECRET })),
        json!({ "secrets": [SECRET] }),
        json!({ "secrets": SECRET }),
        json!({ "secrets": 424_242 }),
        json!({ "new_secret_owner": SECRET }),
        json!({ "new_secret_owner": 424_242 }),
        json!(SECRET),
    ] {
        for error in read_errors(body.clone()) {
            assert!(
                !error.contains("bob") && !error.contains("424"),
                "{body}: {error}"
            );
        }
    }
}

#[test]
fn absent_and_null_fields_are_not_sent() {
    for body in [
        json!({ "name": "n" }),
        json!({ "name": "n", "secrets": null, "new_secret_owner": null }),
    ] {
        assert!(choice(body.clone()).is_empty(), "{body}");
        let read: Body = serde_json::from_str(&body.to_string()).unwrap();
        assert!(read.choice.is_empty(), "{body}");
    }
    let body = json!({ "name": "n", "new_secret_owner": "tenant", "secrets": {
        "A": { "owner": "operator", "value": "v" },
        "B": { "owner": "tenant", "value": null },
    } });
    let read: Body = serde_json::from_str(&body.to_string()).unwrap();
    assert_eq!(read.name, "n");
    assert_eq!(read.choice.new_secret_owner, Some(Tenant));
    let picks = read.choice.secrets.unwrap();
    assert!(picks["A"].owner == Operator && picks["A"].value.as_deref() == Some("v"));
    assert!(picks["B"].owner == Tenant && picks["B"].value.is_none());
}

/// An auth config of `p` that uses `sealed:{secret}`.
async fn uses(e: &Env, t: TenantId, p: Uuid, secret: &str) {
    let input = serde_json::from_value(json!({
        "name": secret, "kind": { "type": "bearer" }, "secret_ref": format!("sealed:{secret}")
    }))
    .unwrap();
    e.store
        .tenant(t)
        .create_auth_config(p, &input)
        .await
        .unwrap();
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|n| (*n).to_owned()).collect()
}

#[tokio::test]
async fn over_is_what_saving_stores() {
    let Some(e) = env().await else { return };
    let (t, p) = tenant(&e).await;
    let ts = e.store.tenant(t);
    let mut in_use = names(&["KEY", "OLD"]);
    for name in &in_use {
        uses(&e, t, p, name).await;
    }
    // Each builds on the one before.
    for (step, body) in [
        // Only the default changes, with names in use.
        json!({ "new_secret_owner": "operator" }),
        json!({ "new_secret_owner": "tenant" }),
        json!({ "secrets": { "OLD": { "owner": "operator", "value": "v" } } }),
        json!({ "new_secret_owner": "operator", "secrets": { "KEY": { "owner": "operator" } } }),
        json!({ "new_secret_owner": "operator" }),
        json!({ "new_secret_owner": "tenant", "secrets": { "OLD": { "owner": "tenant" } } }),
    ]
    .into_iter()
    .enumerate()
    {
        let c = choice(body.clone());
        let predicted = c.over(&ts.secret_owners(p).await.unwrap(), &in_use);
        e.resolver.save_choice(t, p, &c, "ops").await.unwrap();
        let stored = ts.secret_owners(p).await.unwrap();
        for name in in_use.iter().map(String::as_str).chain(["UNKNOWN"]) {
            assert_eq!(predicted.of(name), stored.of(name), "{body}: {name}");
        }
        assert_eq!(predicted, stored, "{body}");
        // A name that comes into use under the operator default.
        if step == 0 {
            uses(&e, t, p, "LATER").await;
            in_use.insert("LATER".into());
        }
    }
}

#[tokio::test]
async fn with_defaults_gives_left_out_names_to_the_new_owner() {
    let Some(e) = env().await else { return };
    let (t, fresh) = tenant(&e).await;
    let existing = project(&e, t, "Billing").await;
    let ts = e.store.tenant(t);
    let used = names(&["A", "B", "C"]);
    // By the time a share is saved, the import has made the configs.
    for name in &used {
        uses(&e, t, fresh, name).await;
        uses(&e, t, existing, name).await;
    }

    let c = choice(json!({ "secrets": {} }))
        .for_share()
        .with_defaults(&used, &BTreeSet::new());
    assert!(!c.has_values());
    e.resolver.save_choice(t, fresh, &c, "ops").await.unwrap();
    let stored = ts.secret_owners(fresh).await.unwrap();
    for name in ["A", "B", "C", "UNKNOWN"] {
        assert_eq!(stored.of(name), Operator, "{name}");
    }

    // A name already in use keeps its owner, a pick keeps what it says.
    let in_use = names(&["A"]);
    let c = choice(json!({ "secrets": { "B": { "owner": "tenant" } } }))
        .for_share()
        .with_defaults(&used, &in_use);
    let picked: Vec<&String> = c.secrets.as_ref().unwrap().keys().collect();
    assert_eq!(picked, ["B", "C"]);
    e.resolver
        .save_choice(t, existing, &c, "ops")
        .await
        .unwrap();
    let stored = ts.secret_owners(existing).await.unwrap();
    assert_eq!(
        (stored.of("A"), stored.of("B"), stored.of("C")),
        (Tenant, Tenant, Operator)
    );

    // Without a new owner there is nothing to add.
    let none = choice(json!({})).with_defaults(&used, &BTreeSet::new());
    assert!(none.is_empty());
    let all_in_use = choice(json!({ "new_secret_owner": "operator" })).with_defaults(&used, &used);
    assert!(all_in_use.secrets.is_none());
}
