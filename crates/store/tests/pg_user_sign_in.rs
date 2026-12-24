//! A tenant user's own sign-in: a linked member with a password account.
#![cfg(feature = "pg")]

use chrono::{Duration, Utc};
use forge_core::{MemberRole, ProjectInput, TenantId};
use forge_store::{
    pg_test, ApiKeyInput, KeyOwner, LinkKind, NewTenantUser, SignIn, Store, StoreError, TenantUser,
    TenantUserPatch,
};
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..10])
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

async fn user(store: &Store, t: TenantId, projects: Option<Vec<Uuid>>) -> TenantUser {
    let u = NewTenantUser {
        contact_email: None,
        login: uniq("ravi"),
        display_name: "Ravi".into(),
        projects,
    };
    store.tenant(t).add_user(&u, "admin").await.unwrap()
}

/// Attaches a sign-in to `user`: (member id, identity id).
async fn attach(store: &Store, t: TenantId, user: Uuid) -> (Uuid, Uuid) {
    let member = Uuid::new_v4();
    let identity = store
        .operator()
        .upsert_identity("local", &format!("{}:{member}", t.0), None, None)
        .await
        .unwrap()
        .id;
    let got = store
        .tenant(t)
        .attach_sign_in(user, member, identity, "admin")
        .await
        .unwrap();
    (got, identity)
}

async fn count(store: &Store, sql: &str, id: Uuid) -> i64 {
    sqlx::query_scalar(sql)
        .bind(id.to_string())
        .fetch_one(pg_test::operator_pool(store))
        .await
        .unwrap()
}

/// An app grant of `identity` for `project`.
async fn grant(store: &Store, t: TenantId, identity: Uuid, project: Uuid) {
    let client = uniq("c");
    let pool = pg_test::operator_pool(store);
    sqlx::query(
        "INSERT INTO oauth_clients (tenant_id, client_id, name, redirect_uris, auth_method, created_at) \
         VALUES ($1, $2, 'App', '[]', 'none', now())",
    )
    .bind(t.0.to_string())
    .bind(&client)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO oauth_grants (tenant_id, id, client_id, project_id, access_hash, access_expires_at, \
         refresh_hash, refresh_expires_at, created_at, subject) \
         VALUES ($1, $2, $3, $4, $5, now(), $6, now(), now(), $7)",
    )
    .bind(t.0.to_string())
    .bind(Uuid::new_v4().to_string())
    .bind(&client)
    .bind(project.to_string())
    .bind(uniq("a"))
    .bind(uniq("r"))
    .bind(identity.to_string())
    .execute(pool)
    .await
    .unwrap();
}

const GRANTS: &str = "SELECT COUNT(*) FROM oauth_grants WHERE subject = $1";
const SESSIONS: &str = "SELECT COUNT(*) FROM portal_sessions WHERE identity_id = $1";
const MEMBERS: &str = "SELECT COUNT(*) FROM tenant_members WHERE id = $1";
const ACCOUNTS: &str = "SELECT COUNT(*) FROM local_accounts WHERE member_id = $1";
const LINKS: &str =
    "SELECT COUNT(*) FROM credential_links WHERE member_id = $1 AND used_at IS NULL";

#[tokio::test]
async fn attach_makes_one_member_with_the_users_projects() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    let u = user(&s, t, Some(vec![p])).await;
    assert_eq!((u.sign_in, u.member_id), (SignIn::None, None));

    let (m, identity) = attach(&s, t, u.id).await;
    let member = ts.get_member(m).await.unwrap();
    assert_eq!(member.role, MemberRole::Member);
    assert_eq!(member.projects, Some(vec![p]));
    assert_eq!(member.identity_id, Some(identity));
    let account = ts.account_for_member(m).await.unwrap().unwrap();
    assert_eq!(account.login, u.login);
    let now = ts.get_user(u.id).await.unwrap();
    assert_eq!((now.sign_in, now.member_id), (SignIn::Invited, Some(m)));
    assert_eq!(ts.user_for_member(m).await.unwrap(), Some(now));

    // Again, and twice at once: still that member.
    assert_eq!(attach(&s, t, u.id).await.0, m);
    let v = user(&s, t, None).await;
    let (a, b) = tokio::join!(attach(&s, t, v.id), attach(&s, t, v.id));
    assert_eq!(a.0, b.0);

    let (secret, _) = ts.issue_link(m, LinkKind::Invite, "admin").await.unwrap();
    ts.consume_link(&secret, "hash").await.unwrap();
    assert_eq!(ts.get_user(u.id).await.unwrap().sign_in, SignIn::Active);
}

#[tokio::test]
async fn project_change_follows_and_drops_grants() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let (p, q) = (project(&s, t).await, project(&s, t).await);
    let u = user(&s, t, None).await;
    let (m, identity) = attach(&s, t, u.id).await;
    grant(&s, t, identity, p).await;
    grant(&s, t, identity, q).await;
    let patch = TenantUserPatch {
        contact_email: None,
        display_name: None,
        projects: Some(Some(vec![p])),
    };
    let u = ts.update_user(u.id, &patch).await.unwrap();
    assert_eq!(u.member_id, Some(m));
    assert_eq!(ts.get_member(m).await.unwrap().projects, Some(vec![p]));
    assert_eq!(count(&s, GRANTS, identity).await, 1);
}

#[tokio::test]
async fn detach_keeps_user_and_keys() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let p = project(&s, t).await;
    let u = user(&s, t, None).await;
    let input = ApiKeyInput {
        name: "k".into(),
        tools: None,
        expires_at: None,
    };
    let (key, _) = ts
        .create_api_key(p, &input, None, Some(KeyOwner::User(u.id)))
        .await
        .unwrap();
    let (m, identity) = attach(&s, t, u.id).await;
    grant(&s, t, identity, p).await;
    ts.issue_link(m, LinkKind::Invite, "admin").await.unwrap();
    ts.create_session(identity).await.unwrap();

    ts.detach_sign_in(u.id).await.unwrap();
    for sql in [MEMBERS, ACCOUNTS, LINKS] {
        assert_eq!(count(&s, sql, m).await, 0, "{sql}");
    }
    for sql in [GRANTS, SESSIONS] {
        assert_eq!(count(&s, sql, identity).await, 0, "{sql}");
    }
    let now = ts.get_user(u.id).await.unwrap();
    assert_eq!((now.sign_in, now.member_id), (SignIn::None, None));
    let keys = ts.list_api_keys(p).await.unwrap();
    assert_eq!(keys.iter().map(|k| k.id).collect::<Vec<_>>(), [key.id]);
    // Nothing to turn off is fine; no such user is not.
    ts.detach_sign_in(u.id).await.unwrap();
    assert!(matches!(
        ts.detach_sign_in(Uuid::new_v4()).await,
        Err(StoreError::NotFound("user"))
    ));
    // It can be turned on again under the same login.
    attach(&s, t, u.id).await;
}

#[tokio::test]
async fn remove_user_removes_the_sign_in() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let u = user(&s, t, None).await;
    let (m, identity) = attach(&s, t, u.id).await;
    ts.create_session(identity).await.unwrap();
    ts.remove_user(u.id).await.unwrap();
    assert_eq!(count(&s, MEMBERS, m).await, 0);
    assert_eq!(count(&s, ACCOUNTS, m).await, 0);
    assert_eq!(count(&s, SESSIONS, identity).await, 0);
    assert!(!ts.login_taken(&u.login).await.unwrap());
}

#[tokio::test]
async fn list_members_leaves_out_linked_members() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let u = user(&s, t, None).await;
    let before = ts.list_members().await.unwrap();
    attach(&s, t, u.id).await;
    assert_eq!(ts.list_members().await.unwrap(), before);
}

#[tokio::test]
async fn accounts_for_login_spans_tenants() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let login = uniq("Shared");
    let mut tenants = Vec::new();
    for _ in 0..3 {
        let t = pg_test::new_tenant(&s).await;
        let u = NewTenantUser {
            contact_email: None,
            login: login.clone(),
            display_name: String::new(),
            projects: None,
        };
        let u = s.tenant(t).add_user(&u, "admin").await.unwrap();
        attach(&s, t, u.id).await;
        tenants.push(t);
    }
    let op = s.operator();
    let found = op
        .accounts_for_login(&format!(" {} ", login.to_uppercase()), 6)
        .await
        .unwrap();
    let mut got: Vec<_> = found.iter().map(|m| m.tenant.id.0).collect();
    let mut want: Vec<_> = tenants.iter().map(|t| t.0).collect();
    got.sort();
    want.sort();
    assert_eq!(got, want);
    assert!(found.iter().all(|m| m.hash.is_none()));
    assert_eq!(op.accounts_for_login(&login, 2).await.unwrap().len(), 2);
    sqlx::query("UPDATE tenants SET status = 'suspended' WHERE id = $1")
        .bind(tenants[0].0.to_string())
        .execute(pg_test::operator_pool(&s))
        .await
        .unwrap();
    assert_eq!(op.accounts_for_login(&login, 6).await.unwrap().len(), 2);
    assert!(op.accounts_for_login("", 6).await.unwrap().is_empty());
}

#[tokio::test]
async fn change_password_keeps_one_session() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let ts = s.tenant(t);
    let u = user(&s, t, None).await;
    let (m, identity) = attach(&s, t, u.id).await;
    let (first, _) = ts.issue_link(m, LinkKind::Invite, "admin").await.unwrap();
    ts.consume_link(&first, "old-hash").await.unwrap();
    let (keep, _) = ts.create_session(identity).await.unwrap();
    let (other, _) = ts.create_session(identity).await.unwrap();
    let (link, _) = ts.issue_link(m, LinkKind::Reset, "admin").await.unwrap();
    ts.note_login(m, false, Utc::now() - Duration::minutes(1))
        .await
        .unwrap();

    let (_, old) = ts.account_for_login(&u.login).await.unwrap().unwrap();
    let old = old.unwrap();
    ts.change_password(m, &old, "new-hash", &keep)
        .await
        .unwrap();
    assert!(ts.session(&keep).await.unwrap().is_some());
    assert!(ts.session(&other).await.unwrap().is_none());
    assert!(ts.link_account(&link).await.unwrap().is_none());
    let (_, hash) = ts.account_for_login(&u.login).await.unwrap().unwrap();
    assert_eq!(hash.as_deref(), Some("new-hash"));
    assert!(matches!(
        ts.change_password(Uuid::new_v4(), "new-hash", "x", &keep)
            .await,
        Err(StoreError::NotFound("account"))
    ));
    // Someone reset it since the old password was checked: theirs stays.
    assert!(matches!(
        ts.change_password(m, &old, "late", &keep).await,
        Err(StoreError::NotFound("account"))
    ));
    let (_, hash) = ts.account_for_login(&u.login).await.unwrap().unwrap();
    assert_eq!(hash.as_deref(), Some("new-hash"));
}

/// Upgrades accept Postgres 14; a column list after SET NULL needs 15.
#[test]
fn migrations_avoid_postgres_15_syntax() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations-pg");
    for f in std::fs::read_dir(dir).unwrap() {
        let path = f.unwrap().path();
        let sql = std::fs::read_to_string(&path).unwrap().to_uppercase();
        let sql = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        for new in ["SET NULL (", "SET DEFAULT (", "NULLS NOT DISTINCT"] {
            assert!(!sql.contains(new), "{}: {new}", path.display());
        }
    }
}

#[tokio::test]
async fn other_tenant_cannot_attach_or_read() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&s).await;
    let other = s.tenant(pg_test::new_tenant(&s).await);
    let u = user(&s, t, None).await;
    let (m, identity) = attach(&s, t, u.id).await;
    assert!(matches!(
        other
            .attach_sign_in(u.id, Uuid::new_v4(), identity, "x")
            .await,
        Err(StoreError::NotFound("user"))
    ));
    assert!(matches!(
        other.detach_sign_in(u.id).await,
        Err(StoreError::NotFound("user"))
    ));
    assert_eq!(other.user_for_member(m).await.unwrap(), None);
    assert_eq!(s.tenant(t).get_user(u.id).await.unwrap().member_id, Some(m));
}
