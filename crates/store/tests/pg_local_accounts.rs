//! Local (password) accounts and one-time credential links on Postgres.
#![cfg(feature = "pg")]

use chrono::{Duration, Utc};
use forge_core::{MemberRole, TenantId};
use forge_store::{key_hash, pg_test, LinkKind, NewMember, NewTenantUser, Store, StoreError};
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..10])
}

/// A member with an identity (as a password admin has) and an account.
async fn admin_with_account(store: &Store, t: TenantId) -> (Uuid, Uuid, String) {
    let ts = store.tenant(t);
    let ident = store
        .operator()
        .upsert_identity("local", &uniq("s"), None, None)
        .await
        .unwrap();
    let m = ts
        .put_identity_member(&ident, MemberRole::Admin, "op")
        .await
        .unwrap();
    let login = uniq("pat");
    ts.create_account(m.id, &login).await.unwrap();
    (m.id, ident.id, login)
}

async fn session_count(store: &Store, identity: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM portal_sessions WHERE identity_id = $1")
        .bind(identity.to_string())
        .fetch_one(pg_test::operator_pool(store))
        .await
        .unwrap()
}

#[tokio::test]
async fn link_is_single_use() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (m, _, login) = admin_with_account(&s, t).await;
    let (secret, exp) = ts.issue_link(m, LinkKind::Invite, "op").await.unwrap();
    assert!(exp > Utc::now() + Duration::hours(23) && exp <= Utc::now() + Duration::hours(24));
    // Only a hash is stored.
    let stored: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM credential_links WHERE token_hash = $1")
            .bind(key_hash(&secret))
            .fetch_one(pg_test::operator_pool(&s))
            .await
            .unwrap();
    assert_eq!(stored, 1);

    let acct = ts.consume_link(&secret, "hash-1").await.unwrap();
    assert_eq!(acct.member_id, m);
    assert!(acct.has_password);
    assert_eq!(acct.reset_by, None);
    let (found, hash) = ts
        .account_for_login(&login.to_uppercase())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.member_id, m);
    assert_eq!(hash.as_deref(), Some("hash-1"));
    let again = ts.consume_link(&secret, "hash-2").await;
    assert!(
        matches!(again, Err(StoreError::NotFound("link"))),
        "{again:?}"
    );
    let (_, hash) = ts.account_for_login(&login).await.unwrap().unwrap();
    assert_eq!(hash.as_deref(), Some("hash-1"));
}

#[tokio::test]
async fn two_concurrent_consumes_one_wins() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (m, _, _) = admin_with_account(&s, t).await;
    let (secret, _) = ts.issue_link(m, LinkKind::Reset, "op").await.unwrap();
    let (a, b) = tokio::join!(
        ts.consume_link(&secret, "hash-a"),
        ts.consume_link(&secret, "hash-b")
    );
    assert_eq!(a.is_ok() as u8 + b.is_ok() as u8, 1, "{a:?} {b:?}");
}

#[tokio::test]
async fn new_link_cancels_older() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (m, _, _) = admin_with_account(&s, t).await;
    let (old, _) = ts.issue_link(m, LinkKind::Invite, "op").await.unwrap();
    let (new, exp) = ts.issue_link(m, LinkKind::Reset, "op").await.unwrap();
    assert!(exp <= Utc::now() + Duration::hours(1));
    let r = ts.consume_link(&old, "h").await;
    assert!(matches!(r, Err(StoreError::NotFound("link"))), "{r:?}");
    ts.consume_link(&new, "h").await.unwrap();
}

#[tokio::test]
async fn expired_link_is_refused() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (m, _, _) = admin_with_account(&s, t).await;
    let (secret, _) = ts.issue_link(m, LinkKind::Invite, "op").await.unwrap();
    sqlx::query("UPDATE credential_links SET expires_at = now() - interval '1 minute' WHERE token_hash = $1")
        .bind(key_hash(&secret))
        .execute(pg_test::operator_pool(&s))
        .await
        .unwrap();
    let r = ts.consume_link(&secret, "h").await;
    assert!(matches!(r, Err(StoreError::NotFound("link"))), "{r:?}");
}

#[tokio::test]
async fn reset_ends_sessions_and_sets_notice_once() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (m, ident, _) = admin_with_account(&s, t).await;
    ts.create_session(ident).await.unwrap();
    ts.create_session(ident).await.unwrap();
    assert_eq!(session_count(&s, ident).await, 2);
    assert!(ts.take_notice(m).await.unwrap().is_none());

    let (secret, _) = ts.issue_link(m, LinkKind::Reset, "owner@op").await.unwrap();
    let acct = ts.consume_link(&secret, "h").await.unwrap();
    assert_eq!(acct.reset_by.as_deref(), Some("owner@op"));
    assert!(acct.reset_at.is_some());
    assert_eq!(session_count(&s, ident).await, 0);

    let (by, at) = ts.take_notice(m).await.unwrap().unwrap();
    assert_eq!(by, "owner@op");
    assert!(at <= Utc::now());
    assert!(ts.take_notice(m).await.unwrap().is_none());
}

#[tokio::test]
async fn five_failures_lock_then_success_clears() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (m, _, login) = admin_with_account(&s, t).await;
    let t0 = Utc::now();
    for _ in 0..4 {
        ts.note_login(m, false, t0).await.unwrap();
    }
    let (a, _) = ts.account_for_login(&login).await.unwrap().unwrap();
    assert_eq!(a.locked_until, None);
    ts.note_login(m, false, t0).await.unwrap();
    let (a, _) = ts.account_for_login(&login).await.unwrap().unwrap();
    let until = a.locked_until.expect("locked after five failures");
    assert!(
        (until - (t0 + Duration::minutes(15)))
            .num_milliseconds()
            .abs()
            < 5
    );

    ts.note_login(m, true, t0).await.unwrap();
    let (a, _) = ts.account_for_login(&login).await.unwrap().unwrap();
    assert_eq!(a.locked_until, None);
    let n: i32 = sqlx::query_scalar("SELECT failed_count FROM local_accounts WHERE member_id = $1")
        .bind(m.to_string())
        .fetch_one(pg_test::operator_pool(&s))
        .await
        .unwrap();
    assert_eq!(n, 0);
    // The count starts over: four more failures do not lock.
    for _ in 0..4 {
        ts.note_login(m, false, t0).await.unwrap();
    }
    let (a, _) = ts.account_for_login(&login).await.unwrap().unwrap();
    assert_eq!(a.locked_until, None);
}

#[tokio::test]
async fn rls_hides_other_tenants_accounts() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t1 = pg_test::new_tenant(&s).await;
    let t2 = pg_test::new_tenant(&s).await;
    let (m, _, login) = admin_with_account(&s, t1).await;
    let ts1 = s.tenant(t1);
    let ts2 = s.tenant(t2);
    let (secret, _) = ts1.issue_link(m, LinkKind::Invite, "op").await.unwrap();
    assert!(ts2.account_for_login(&login).await.unwrap().is_none());
    let r = ts2.consume_link(&secret, "h").await;
    assert!(matches!(r, Err(StoreError::NotFound("link"))), "{r:?}");
    assert!(ts2.take_notice(m).await.unwrap().is_none());
    let r = ts2.issue_link(m, LinkKind::Invite, "op").await;
    assert!(r.is_err());
    // A member of another tenant cannot get an account here either.
    let r = ts2.create_account(m, &uniq("x")).await;
    assert!(r.is_err());
    assert!(ts1.account_for_login(&login).await.unwrap().is_some());
}

#[tokio::test]
async fn account_login_unique_against_users_and_members() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (_, _, login) = admin_with_account(&s, t).await;
    assert!(ts.login_taken(&login.to_uppercase()).await.unwrap());

    // An account login blocks a user and a member with the same login.
    let u = ts
        .add_user(
            &NewTenantUser {
                contact_email: None,
                login: login.to_uppercase(),
                display_name: String::new(),
                projects: None,
            },
            "op",
        )
        .await;
    assert!(matches!(u, Err(StoreError::Conflict(_))), "{u:?}");
    let m = ts
        .add_member(
            &NewMember {
                email: None,
                subject: Some(login.clone()),
                role: MemberRole::Member,
                projects: None,
            },
            "op",
        )
        .await;
    assert!(matches!(m, Err(StoreError::Conflict(_))), "{m:?}");

    // A user login and a member subject block an account login.
    let ident = s
        .operator()
        .upsert_identity("local", &uniq("s"), None, None)
        .await
        .unwrap();
    let mem = ts
        .put_identity_member(&ident, MemberRole::Admin, "op")
        .await
        .unwrap();
    let ulogin = uniq("usr");
    ts.add_user(
        &NewTenantUser {
            contact_email: None,
            login: ulogin.clone(),
            display_name: String::new(),
            projects: None,
        },
        "op",
    )
    .await
    .unwrap();
    let r = ts.create_account(mem.id, &ulogin.to_uppercase()).await;
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
    let slogin = uniq("sub");
    ts.add_member(
        &NewMember {
            email: None,
            subject: Some(slogin.clone()),
            role: MemberRole::Member,
            projects: None,
        },
        "op",
    )
    .await
    .unwrap();
    let r = ts.create_account(mem.id, &slogin).await;
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
    // Another account with the same login conflicts too.
    let r = ts.create_account(mem.id, &login).await;
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
}

#[tokio::test]
async fn lock_expires_and_count_restarts() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (m, _, login) = admin_with_account(&s, t).await;
    let t0 = Utc::now();
    for _ in 0..5 {
        ts.note_login(m, false, t0).await.unwrap();
    }
    let t1 = t0 + Duration::minutes(16);
    ts.note_login(m, false, t1).await.unwrap();
    let (a, _) = ts.account_for_login(&login).await.unwrap().unwrap();
    assert_eq!(a.locked_until, None);
    // Four more at t1 (five in all since expiry) lock again.
    for _ in 0..4 {
        ts.note_login(m, false, t1).await.unwrap();
    }
    let (a, _) = ts.account_for_login(&login).await.unwrap().unwrap();
    assert!(a.locked_until.is_some());
}

#[tokio::test]
async fn failures_during_lock_do_not_extend_it() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (m, _, login) = admin_with_account(&s, t).await;
    let t0 = Utc::now();
    for _ in 0..5 {
        ts.note_login(m, false, t0).await.unwrap();
    }
    let (a, _) = ts.account_for_login(&login).await.unwrap().unwrap();
    let until = a.locked_until.unwrap();
    for i in 1..=10 {
        ts.note_login(m, false, t0 + Duration::minutes(i))
            .await
            .unwrap();
    }
    let (a, _) = ts.account_for_login(&login).await.unwrap().unwrap();
    assert_eq!(a.locked_until, Some(until));
}

#[tokio::test]
async fn create_account_allows_members_own_email() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let email = format!("{}@acme.test", uniq("own"));
    let mk = |e: &str| NewMember {
        email: Some(e.into()),
        subject: None,
        role: MemberRole::Admin,
        projects: None,
    };
    let me = ts.add_member(&mk(&email), "op").await.unwrap();
    ts.create_account(me.id, &email).await.unwrap();
    // Another member's email still conflicts.
    let other_email = format!("{}@acme.test", uniq("oth"));
    ts.add_member(&mk(&other_email), "op").await.unwrap();
    let r = ts.create_account(me.id, &other_email.to_uppercase()).await;
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
}
