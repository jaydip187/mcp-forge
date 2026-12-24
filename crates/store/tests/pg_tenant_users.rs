//! Key-holding users, key owners, shared logins and the inbound method
//! choice on Postgres.
#![cfg(feature = "pg")]

use forge_core::{InboundChoice, MemberRole, ProjectInput, TenantId};
use forge_store::{
    pg_test, ApiKeyInput, KeyOwner, NewMember, NewTenantUser, Store, StoreError, TenantUserPatch,
};
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..10])
}

fn new_user(login: &str) -> NewTenantUser {
    NewTenantUser {
        contact_email: None,
        login: login.into(),
        display_name: "Some One".into(),
        projects: None,
    }
}

async fn project(store: &Store, t: TenantId) -> Uuid {
    store
        .tenant(t)
        .create_project(&ProjectInput {
            name: uniq("P"),
            slug: None,
        })
        .await
        .unwrap()
        .id
}

fn key_input() -> ApiKeyInput {
    ApiKeyInput {
        name: uniq("k"),
        tools: None,
        expires_at: None,
    }
}

async fn key_count(store: &Store, id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM api_keys WHERE id = $1")
        .bind(id.to_string())
        .fetch_one(pg_test::operator_pool(store))
        .await
        .unwrap()
}

#[tokio::test]
async fn add_list_update_remove_user() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    let login = uniq("bob");
    let u = ts
        .add_user(&new_user(&format!("  {login} ")), "admin")
        .await
        .unwrap();
    assert_eq!(u.login, login);
    assert_eq!(u.created_by.as_deref(), Some("admin"));
    assert_eq!(u.projects, None);
    assert_eq!(ts.list_users().await.unwrap(), vec![u.clone()]);
    assert_eq!(ts.get_user(u.id).await.unwrap(), u);

    let u2 = ts
        .update_user(
            u.id,
            &TenantUserPatch {
                contact_email: None,
                display_name: Some("Bob B".into()),
                projects: Some(Some(vec![p])),
            },
        )
        .await
        .unwrap();
    assert_eq!(u2.display_name, "Bob B");
    assert_eq!(u2.projects, Some(vec![p]));
    assert_eq!(ts.get_user(u.id).await.unwrap(), u2);
    let u3 = ts
        .update_user(
            u.id,
            &TenantUserPatch {
                contact_email: None,
                display_name: None,
                projects: Some(None),
            },
        )
        .await
        .unwrap();
    assert_eq!((u3.display_name.as_str(), u3.projects), ("Bob B", None));

    // A project outside the tenant is refused.
    let bad = ts
        .update_user(
            u.id,
            &TenantUserPatch {
                contact_email: None,
                display_name: None,
                projects: Some(Some(vec![Uuid::new_v4()])),
            },
        )
        .await;
    assert!(matches!(bad, Err(StoreError::Validation(_))));

    assert_eq!(ts.remove_user(u.id).await.unwrap().id, u.id);
    assert!(matches!(
        ts.get_user(u.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        ts.remove_user(u.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(ts.list_users().await.unwrap().is_empty());
}

#[tokio::test]
async fn login_unique_across_members_and_users() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let name = uniq("ann");
    ts.add_member(
        &NewMember {
            email: Some(format!("{}@x.io", name.to_uppercase())),
            subject: None,
            role: MemberRole::Member,
            projects: None,
        },
        "admin",
    )
    .await
    .unwrap();
    let login = format!("{name}@x.io");
    assert!(ts.login_taken(&login).await.unwrap());
    assert!(matches!(
        ts.add_user(&new_user(&login), "admin").await,
        Err(StoreError::Conflict(_))
    ));
    // A member with only a subject takes that as login.
    let sub = uniq("sub-");
    ts.add_member(
        &NewMember {
            email: None,
            subject: Some(sub.clone()),
            role: MemberRole::Member,
            projects: None,
        },
        "admin",
    )
    .await
    .unwrap();
    assert!(ts.login_taken(&sub.to_uppercase()).await.unwrap());
    // Users block each other, ignoring case.
    let u = uniq("Cy");
    ts.add_user(&new_user(&u), "admin").await.unwrap();
    assert!(matches!(
        ts.add_user(&new_user(&u.to_lowercase()), "admin").await,
        Err(StoreError::Conflict(_))
    ));
    assert!(!ts.login_taken(&uniq("free")).await.unwrap());
    // Another tenant is unaffected.
    let other = s.tenant(pg_test::new_tenant(&s).await);
    assert!(!other.login_taken(&login).await.unwrap());
    // Bad logins are refused.
    for bad in ["", "   ", "a\nb"] {
        assert!(matches!(
            ts.add_user(&new_user(bad), "admin").await,
            Err(StoreError::Validation(_))
        ));
    }
}

#[tokio::test]
async fn removing_user_deletes_their_keys() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    let u = ts.add_user(&new_user(&uniq("u")), "admin").await.unwrap();
    let (mine, _) = ts
        .create_api_key(p, &key_input(), None, Some(KeyOwner::User(u.id)))
        .await
        .unwrap();
    let (other, _) = ts
        .create_api_key(p, &key_input(), None, None)
        .await
        .unwrap();
    assert_eq!(mine.owner, Some(KeyOwner::User(u.id)));
    let listed = ts.list_api_keys(p).await.unwrap();
    assert!(listed
        .iter()
        .any(|k| k.id == mine.id && k.owner == mine.owner));
    ts.remove_user(u.id).await.unwrap();
    assert_eq!(key_count(&s, mine.id).await, 0);
    assert_eq!(key_count(&s, other.id).await, 1);
}

#[tokio::test]
async fn removing_member_deletes_their_keys() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    let m = ts
        .add_member(
            &NewMember {
                email: Some(format!("{}@x.io", uniq("m"))),
                subject: None,
                role: MemberRole::Member,
                projects: None,
            },
            "admin",
        )
        .await
        .unwrap();
    let (mine, secret) = ts
        .create_api_key(p, &key_input(), None, Some(KeyOwner::Member(m.id)))
        .await
        .unwrap();
    // The operator lookup reports the owner too.
    let (_, found) = s
        .operator()
        .resolve_api_key(&secret)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.owner, Some(KeyOwner::Member(m.id)));
    ts.remove_member(m.id).await.unwrap();
    assert_eq!(key_count(&s, mine.id).await, 0);
}

#[tokio::test]
async fn key_cannot_have_two_owners() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    let u = ts.add_user(&new_user(&uniq("u")), "admin").await.unwrap();
    let m = ts
        .add_member(
            &NewMember {
                email: Some(format!("{}@x.io", uniq("m"))),
                subject: None,
                role: MemberRole::Member,
                projects: None,
            },
            "admin",
        )
        .await
        .unwrap();
    let (k, _) = ts
        .create_api_key(p, &key_input(), None, Some(KeyOwner::User(u.id)))
        .await
        .unwrap();
    let r = sqlx::query("UPDATE api_keys SET owner_member_id = $1 WHERE id = $2")
        .bind(m.id.to_string())
        .bind(k.id.to_string())
        .execute(pg_test::operator_pool(&s))
        .await;
    assert!(r.is_err(), "the CHECK constraint must refuse two owners");
}

#[tokio::test]
async fn rls_hides_other_tenants_users() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let a = s.tenant(pg_test::new_tenant(&s).await);
    let b = s.tenant(pg_test::new_tenant(&s).await);
    let ua = a.add_user(&new_user(&uniq("a")), "admin").await.unwrap();
    assert!(b.list_users().await.unwrap().is_empty());
    assert!(matches!(
        b.get_user(ua.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        b.remove_user(ua.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(a.list_users().await.unwrap().len(), 1);
    // The same login may exist in both tenants.
    b.add_user(&new_user(&ua.login), "admin").await.unwrap();
}

#[tokio::test]
async fn migration_turns_every_method_on_for_existing_tenants() {
    let Some((old, owner)) = pg_test::store_until(NAME, 17).await else {
        return;
    };
    // A tenant as 0.4 wrote it: no `inbound` in its policy.
    let t = TenantId(Uuid::new_v4());
    sqlx::query(
        "INSERT INTO tenants (id, slug, name, status, policy, data_key, data_key_kek, created_at, updated_at)          VALUES ($1, $2, 'Old', 'active', '{\"limits\":{}}', $3, 'test', now(), now())",
    )
    .bind(t.0.to_string())
    .bind(uniq("old"))
    .bind(vec![0u8; 32])
    .execute(pg_test::operator_pool(&old))
    .await
    .unwrap();
    let before: String = sqlx::query_scalar("SELECT policy FROM tenants WHERE id = $1")
        .bind(t.0.to_string())
        .fetch_one(pg_test::operator_pool(&old))
        .await
        .unwrap();
    assert!(!before.contains("inbound"), "{before}");
    Store::migrate_pg(&owner).await.unwrap();
    let t_after = old.operator().get_tenant(t).await.unwrap();
    let inbound = t_after.policy.inbound;
    assert!(inbound.oauth && inbound.external_jwt && inbound.api_key);
    assert_eq!(inbound.key_max_days, None);
    assert_eq!(
        old.tenant(t).inbound_choice().await.unwrap(),
        InboundChoice::all_on()
    );
}

#[tokio::test]
async fn new_tenant_gets_default_choice() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let c = s.tenant(t).inbound_choice().await.unwrap();
    assert_eq!(c, InboundChoice::default());
    assert!(!c.api_key);
    s.tenant(t)
        .set_inbound_choice(&InboundChoice::all_on())
        .await
        .unwrap();
    assert_eq!(
        s.tenant(t).inbound_choice().await.unwrap(),
        InboundChoice::all_on()
    );
}

#[tokio::test]
async fn owner_must_be_in_same_tenant() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let ta = pg_test::new_tenant(&s).await;
    let tb = pg_test::new_tenant(&s).await;
    let (a, b) = (s.tenant(ta), s.tenant(tb));
    let pa = project(&s, ta).await;
    let ub = b.add_user(&new_user(&uniq("u")), "admin").await.unwrap();
    let mb = b
        .add_member(
            &NewMember {
                email: Some(format!("{}@x.io", uniq("m"))),
                subject: None,
                role: MemberRole::Member,
                projects: None,
            },
            "admin",
        )
        .await
        .unwrap();
    assert!(a
        .create_api_key(pa, &key_input(), None, Some(KeyOwner::User(ub.id)))
        .await
        .is_err());
    assert!(a
        .create_api_key(pa, &key_input(), None, Some(KeyOwner::Member(mb.id)))
        .await
        .is_err());
}

#[tokio::test]
async fn member_login_unique_against_users() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let ts = s.tenant(pg_test::new_tenant(&s).await);
    let name = uniq("ann");
    ts.add_user(&new_user(&format!("{name}@x.io")), "admin")
        .await
        .unwrap();
    let member = |email: String| NewMember {
        email: Some(email),
        subject: None,
        role: MemberRole::Member,
        projects: None,
    };
    assert!(matches!(
        ts.add_member(&member(format!("{}@X.IO", name.to_uppercase())), "admin")
            .await,
        Err(StoreError::Conflict(_))
    ));
    // Subject-only members share the namespace too.
    let sub = uniq("sub-");
    ts.add_user(&new_user(&sub), "admin").await.unwrap();
    let r = ts
        .add_member(
            &NewMember {
                email: None,
                subject: Some(sub.to_uppercase()),
                role: MemberRole::Member,
                projects: None,
            },
            "admin",
        )
        .await;
    assert!(matches!(r, Err(StoreError::Conflict(_))));
    // Concurrent adds of one login: exactly one wins.
    let login = format!("{}@x.io", uniq("race"));
    let (nm, nu) = (member(login.clone()), new_user(&login));
    let (r1, r2) = tokio::join!(ts.add_member(&nm, "admin"), ts.add_user(&nu, "admin"));
    assert_eq!(r1.is_ok() as u8 + r2.is_ok() as u8, 1);
}
