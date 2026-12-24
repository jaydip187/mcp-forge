//! Carrying a self-hosted install into a tenant: access keys by their
//! hashes and passwords by their PHC strings, so both keep working.
#![cfg(feature = "pg")]

use forge_core::{MemberRole, ProjectInput};
use forge_store::{pg_test, ApiKeyInput, Store};
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..10])
}

#[tokio::test]
async fn key_carried_by_hash_keeps_working() {
    let Some(pg) = pg_test::store(NAME).await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let local = Store::open(dir.path()).await.unwrap();
    let lt = local.local();
    let lp = lt
        .create_project(&ProjectInput {
            name: "CRM".into(),
            slug: Some("crm".into()),
        })
        .await
        .unwrap();
    let input = ApiKeyInput {
        name: "ci".into(),
        tools: Some(vec!["ping".into()]),
        expires_at: None,
    };
    let (_, secret) = lt
        .create_api_key(lp.id, &input, Some("me"), None)
        .await
        .unwrap();

    let keys = lt.api_key_hashes(lp.id).await.unwrap();
    assert_eq!(keys.len(), 1);
    let (src, hash) = &keys[0];
    assert_eq!(hash, &forge_store::key_hash(&secret));

    let t = pg_test::new_tenant(&pg).await;
    let ts = pg.tenant(t);
    let tp = ts
        .create_project(&ProjectInput {
            name: "CRM".into(),
            slug: Some(uniq("crm")),
        })
        .await
        .unwrap();
    let carried = ts.insert_api_key_hashed(tp.id, src, hash).await.unwrap();
    assert_eq!(carried.project_id, tp.id);
    assert_eq!(carried.name, "ci");
    assert_eq!(carried.prefix, src.prefix);
    assert_eq!(carried.tools, src.tools);
    let (tenant, found) = pg
        .operator()
        .resolve_api_key(&secret)
        .await
        .unwrap()
        .expect("carried key works");
    assert_eq!(tenant, t);
    assert_eq!(found.id, carried.id);
}

#[tokio::test]
async fn password_hash_carried_as_is() {
    let Some(pg) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&pg).await;
    let ts = pg.tenant(t);
    let member_id = Uuid::new_v4();
    let ident = pg
        .operator()
        .upsert_identity("local", &format!("{}:{member_id}", t.0), None, None)
        .await
        .unwrap();
    let login = uniq("admin");
    ts.add_local_member(
        member_id,
        ident.id,
        &login,
        MemberRole::Admin,
        "upgrade",
        None,
    )
    .await
    .unwrap();
    let phc = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA";
    ts.set_password_hash(member_id, phc).await.unwrap();
    let (acct, hash) = ts.account_for_login(&login).await.unwrap().unwrap();
    assert!(acct.has_password);
    assert_eq!(hash.as_deref(), Some(phc));
}
