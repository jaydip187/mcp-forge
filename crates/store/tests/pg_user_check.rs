//! Contact emails and a project's user check on Postgres.
#![cfg(feature = "pg")]

use forge_core::{MemberRole, ProjectInput, Rollout, TenantId};
use forge_store::{
    pg_test, NewMember, NewTemplate, NewTenantUser, Store, StoreError, TenantUserPatch,
};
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

/// The operator's own tenant with a project `orders`.
async fn source(s: &Store) -> (TenantId, Uuid) {
    let home = pg_test::new_tenant(s).await;
    let p = s.tenant(home).create_project(&input("Orders")).await;
    (home, p.unwrap().id)
}

fn input(name: &str) -> ProjectInput {
    ProjectInput {
        name: name.into(),
        slug: None,
    }
}

/// A new tenant with the source shared to it as `name`: tenant, its project.
async fn linked(s: &Store, (home, src): (TenantId, Uuid), name: &str) -> (TenantId, Uuid) {
    let t = pg_test::new_tenant(s).await;
    let lock = s.operator().lock_source(home, src).await.unwrap();
    let rev = Uuid::new_v4().to_string();
    let (template, _) = lock.publish(&rev, "{}").await.unwrap();
    let ts = s.tenant(t);
    let p = ts
        .create_linked_project(&input(name), template, src, None)
        .await;
    (t, p.unwrap().id)
}

#[tokio::test]
async fn check_reaches_only_tenants_linked_to_the_project() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (op, src) = (s.operator(), source(&s).await);
    let (a, pa) = linked(&s, src, "Zeta desk").await;
    let (b, pb) = linked(&s, src, "Order desk").await;
    let other = source(&s).await;
    let (c, _) = linked(&s, other, "Other").await;
    // A project of their own doesn't get it.
    s.tenant(a).create_project(&input("Mine")).await.unwrap();
    assert!(op.user_check(src.0, src.1).await.unwrap().is_none());
    assert!(op.checks_for(a).await.unwrap().is_empty());
    let made = op
        .save_user_check(src.0, src.1, "https://a.example/1", (b"sealed", "k1"))
        .await
        .unwrap();
    assert!(made);
    for (t, p, name) in [(a, pa, "Zeta desk"), (b, pb, "Order desk")] {
        let got = op.checks_for(t).await.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (
                got[0].project_id,
                &*got[0].project_name,
                &*got[0].source_slug
            ),
            (p, name, "orders")
        );
        assert_eq!(got[0].check.url, "https://a.example/1");
        assert_eq!(got[0].check.secret_wrapped, b"sealed");
        // The secret isn't in what a log would print.
        let printed = format!("{got:?}");
        assert!(!printed.contains(&format!("{:?}", b"sealed")), "{printed}");
    }
    assert!(op.checks_for(c).await.unwrap().is_empty());
    // Asked for under the wrong tenant, there is none.
    assert!(op.user_check(a, src.1).await.unwrap().is_none());
    assert!(!op.delete_user_check(a, src.1).await.unwrap());
    assert!(op.delete_user_check(src.0, src.1).await.unwrap());
    assert!(op.checks_for(a).await.unwrap().is_empty());
}

#[tokio::test]
async fn copies_have_no_check() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (op, (home, src)) = (s.operator(), source(&s).await);
    op.save_user_check(home, src, "https://a.example/1", (b"one", "k1"))
        .await
        .unwrap();
    // Made from a template, not linked to the project.
    let template = op
        .create_template(&NewTemplate {
            slug: uniq("tpl"),
            name: "Orders".into(),
            description: None,
            rollout: Rollout::Manual,
            stage: None,
        })
        .await
        .unwrap();
    op.add_version(template.id, "{}", None, None).await.unwrap();
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let copy = ts.create_project(&input("Orders")).await.unwrap().id;
    ts.create_instance(copy, template.id, 1, &Default::default(), None, false)
        .await
        .unwrap();
    assert!(op.checks_for(t).await.unwrap().is_empty());
}

#[tokio::test]
async fn second_first_save_keeps_the_secret() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (op, (home, p)) = (s.operator(), source(&s).await);
    let save = |url: &'static str, secret: &'static [u8]| {
        let op = s.operator();
        async move {
            op.save_user_check(home, p, url, (secret, "k"))
                .await
                .unwrap()
        }
    };
    let (one, two) = tokio::join!(
        save("https://a.example/1", b"one"),
        save("https://a.example/1", b"two")
    );
    assert!(one != two, "one of them made it");
    let c = op.user_check(home, p).await.unwrap().unwrap();
    assert_eq!(c.secret_wrapped, if one { b"one" } else { b"two" });
    assert!(!save("https://a.example/2", b"three").await);
    let after = op.user_check(home, p).await.unwrap().unwrap();
    assert_eq!(after.url, "https://a.example/2");
    assert_eq!(after.secret_wrapped, c.secret_wrapped);
}

#[tokio::test]
async fn new_secret_keeps_the_address() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (op, (home, p)) = (s.operator(), source(&s).await);
    assert!(matches!(
        op.replace_user_check_secret(home, p, b"x", "k").await,
        Err(StoreError::NotFound(_))
    ));
    op.save_user_check(home, p, "https://a.example/1", (b"one", "k1"))
        .await
        .unwrap();
    op.replace_user_check_secret(home, p, b"two", "k2")
        .await
        .unwrap();
    let c = op.user_check(home, p).await.unwrap().unwrap();
    assert_eq!(
        (&*c.url, &*c.secret_wrapped, &*c.secret_kek),
        ("https://a.example/1", &b"two"[..], "k2")
    );
}

#[tokio::test]
async fn deleting_the_project_deletes_its_check() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (op, (home, p)) = (s.operator(), source(&s).await);
    op.save_user_check(home, p, "https://a.example/1", (b"one", "k1"))
        .await
        .unwrap();
    s.tenant(home).delete_project(p).await.unwrap();
    assert!(op.user_check(home, p).await.unwrap().is_none());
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
