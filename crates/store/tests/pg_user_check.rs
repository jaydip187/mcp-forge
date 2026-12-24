//! Contact emails and a tenant's user check on Postgres.
#![cfg(feature = "pg")]

use forge_core::MemberRole;
use forge_store::{pg_test, NewMember, NewTenantUser, StoreError, TenantUserPatch};
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..10])
}

fn user(login: &str, email: Option<&str>) -> NewTenantUser {
    NewTenantUser {
        login: login.into(),
        display_name: String::new(),
        projects: None,
        contact_email: email.map(str::to_owned),
    }
}

#[tokio::test]
async fn another_tenant_sees_nothing() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (a, b) = (pg_test::new_tenant(&s).await, pg_test::new_tenant(&s).await);
    let (ta, tb) = (s.tenant(a), s.tenant(b));
    assert!(ta.user_check().await.unwrap().is_none());
    // Without a check there is no secret to keep.
    assert!(matches!(
        ta.put_user_check("https://a.example/1", None).await,
        Err(StoreError::NotFound(_))
    ));
    ta.put_user_check("https://a.example/1", Some((b"sealed", "k1")))
        .await
        .unwrap();
    // A new address keeps the secret.
    ta.put_user_check("https://a.example/2", None)
        .await
        .unwrap();
    let c = ta.user_check().await.unwrap().unwrap();
    assert_eq!(
        (&*c.url, &*c.secret_wrapped, &*c.secret_kek),
        ("https://a.example/2", &b"sealed"[..], "k1")
    );
    // The secret isn't in what a log would print.
    assert!(!format!("{c:?}").contains(&format!("{:?}", c.secret_wrapped)));
    assert!(tb.user_check().await.unwrap().is_none());
    assert!(!tb.delete_user_check().await.unwrap());
    assert!(ta.user_check().await.unwrap().is_some());
    let with = s.operator().tenants_with_user_check().await.unwrap();
    assert!(with.contains(&a) && !with.contains(&b));
    assert!(ta.delete_user_check().await.unwrap());
    assert!(ta.user_check().await.unwrap().is_none());
}

#[tokio::test]
async fn two_people_may_share_an_email() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let ts = s.tenant(pg_test::new_tenant(&s).await);
    let mail = "ana@acme.example";
    let one = ts
        .add_user(&user(&uniq("a"), Some(mail)), "t")
        .await
        .unwrap();
    let two = ts
        .add_user(&user(&uniq("b"), Some(mail)), "t")
        .await
        .unwrap();
    assert_eq!(one.contact_email.as_deref(), Some(mail));
    assert_eq!(two.contact_email, one.contact_email);
    let set = |e: Option<&str>| TenantUserPatch {
        contact_email: e.map(str::to_owned),
        ..Default::default()
    };
    // Absent keeps it.
    let kept = ts.update_user(two.id, &set(None)).await.unwrap();
    assert_eq!(kept.contact_email.as_deref(), Some(mail));
    let new = ts.update_user(two.id, &set(Some("b@x.io"))).await.unwrap();
    assert_eq!(new.contact_email.as_deref(), Some("b@x.io"));
    assert_eq!(ts.get_user(two.id).await.unwrap(), new);
}

#[tokio::test]
async fn contact_email_is_not_a_login() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let ts = s.tenant(pg_test::new_tenant(&s).await);
    let mail = format!("{}@acme.example", uniq("ana"));
    let id = Uuid::new_v4();
    let who = s
        .operator()
        .upsert_identity("local", &id.to_string(), None, None)
        .await
        .unwrap();
    let m = ts
        .add_local_member(
            id,
            who.id,
            &uniq("ana"),
            MemberRole::Admin,
            "t",
            Some(&mail),
        )
        .await
        .unwrap();
    // Kept apart from the email that providers sign in with.
    assert_eq!(
        (m.email.as_deref(), m.contact_email.as_deref()),
        (None, Some(&*mail))
    );
    assert!(!ts.login_taken(&mail).await.unwrap());
    // So someone who does sign in with that address can still be added.
    let other = ts
        .add_member(
            &NewMember {
                email: Some(mail.clone()),
                subject: None,
                role: MemberRole::Member,
                projects: None,
            },
            "t",
        )
        .await
        .unwrap();
    assert_ne!(other.id, m.id);
}

#[tokio::test]
async fn old_rows_have_no_email() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let ts = s.tenant(pg_test::new_tenant(&s).await);
    let u = ts.add_user(&user(&uniq("a"), None), "t").await.unwrap();
    assert_eq!(u.contact_email, None);
    assert_eq!(ts.list_users().await.unwrap(), vec![u]);
}
