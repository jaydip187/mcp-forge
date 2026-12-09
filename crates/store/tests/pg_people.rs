//! Identities, tenant members, portal sessions, pending sign-in state and
//! the admin audit log on Postgres.
#![cfg(feature = "pg")]

use chrono::{Duration, Utc};
use forge_core::{MemberRole, ProjectInput, TenantId};
use forge_store::{pg_test, MemberPatch, NewMember, Store, StoreError};
use serde_json::json;
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");
const ISS: &str = "https://idp.test";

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

fn by_email(email: &str, role: MemberRole) -> NewMember {
    NewMember {
        email: Some(email.into()),
        subject: None,
        role,
        projects: None,
    }
}

/// A grant held by `subject` on `project`, inserted directly.
async fn grant(store: &Store, t: TenantId, project: Uuid, subject: Uuid) -> String {
    let pool = pg_test::operator_pool(store);
    let client = uniq("mcpc_");
    sqlx::query(
        "INSERT INTO oauth_clients (tenant_id, client_id, name, redirect_uris, auth_method, created_at) \
         VALUES ($1, $2, 'App', '[\"https://app.test/cb\"]', 'none', now())",
    )
    .bind(t.0.to_string())
    .bind(&client)
    .execute(pool)
    .await
    .unwrap();
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO oauth_grants (tenant_id, id, client_id, project_id, access_hash, access_expires_at, \
         refresh_hash, refresh_expires_at, created_at, subject) \
         VALUES ($1, $2, $3, $4, $5, now() + interval '1 hour', $6, now() + interval '1 day', now(), $7)",
    )
    .bind(t.0.to_string())
    .bind(&id)
    .bind(&client)
    .bind(project.to_string())
    .bind(uniq("a"))
    .bind(uniq("r"))
    .bind(subject.to_string())
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn grant_exists(store: &Store, id: &str) -> bool {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM oauth_grants WHERE id = $1")
        .bind(id)
        .fetch_one(pg_test::operator_pool(store))
        .await
        .unwrap()
        == 1
}

#[tokio::test]
async fn members_by_email_or_subject() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let ts = store.tenant(t);
    let email = format!("{}@acme.test", uniq("a"));
    let sub = uniq("sub");
    let a = ts
        .add_member(&by_email(&email, MemberRole::Admin), "op")
        .await
        .unwrap();
    assert_eq!(a.role, MemberRole::Admin);
    assert_eq!(a.identity_id, None);
    ts.add_member(
        &NewMember {
            email: None,
            subject: Some(sub.clone()),
            role: MemberRole::Member,
            projects: Some(vec![]),
        },
        "op",
    )
    .await
    .unwrap();
    // Duplicates (email ignoring case) conflict; a row needs email or subject.
    let dup = ts
        .add_member(&by_email(&email.to_uppercase(), MemberRole::Member), "op")
        .await;
    assert!(matches!(dup, Err(StoreError::Conflict(_))), "{dup:?}");
    let none = ts
        .add_member(
            &NewMember {
                email: None,
                subject: None,
                role: MemberRole::Member,
                projects: None,
            },
            "op",
        )
        .await;
    assert!(matches!(none, Err(StoreError::Validation(_))), "{none:?}");
    assert_eq!(ts.list_members().await.unwrap().len(), 2);

    // The subject row matches the IdP identity with that subject.
    let op = store.operator();
    let who = op
        .upsert_identity(ISS, &sub, None, Some("Sam"))
        .await
        .unwrap();
    let m = ts
        .member_for_identity(&who, Some(ISS), None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m.identity_id, Some(who.id));
    assert_eq!(m.projects, Some(vec![]));
    // Same subject at another issuer isn't the same person.
    let other = op.upsert_identity("embed", &sub, None, None).await.unwrap();
    assert_ne!(other.id, who.id);
    assert!(ts
        .member_for_identity(&other, Some(ISS), None)
        .await
        .unwrap()
        .is_none());
    // Upsert keeps the id and refreshes the profile.
    let again = op
        .upsert_identity(ISS, &sub, Some("sam@acme.test"), Some("Samuel"))
        .await
        .unwrap();
    assert_eq!(again.id, who.id);
    assert_eq!(again.name.as_deref(), Some("Samuel"));
}

#[tokio::test]
async fn email_links_only_when_verified() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let ts = store.tenant(t);
    let local = uniq("alice");
    ts.add_member(
        &by_email(&format!("{local}@acme.test"), MemberRole::Member),
        "op",
    )
    .await
    .unwrap();
    let id = store
        .operator()
        .upsert_identity(
            ISS,
            &uniq("s"),
            Some(&format!("{}@Acme.test", local.to_uppercase())),
            None,
        )
        .await
        .unwrap();
    assert!(ts
        .member_for_identity(&id, Some(ISS), None)
        .await
        .unwrap()
        .is_none());
    let m = ts
        .member_for_identity(&id, Some(ISS), id.email.as_deref())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m.identity_id, Some(id.id));
    // Linked now: found by identity even without the verified flag.
    assert!(ts
        .member_for_identity(&id, Some(ISS), None)
        .await
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn subject_rows_are_for_the_idp_only() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let ts = store.tenant(t);
    let sub = uniq("auth0|");
    ts.add_member(
        &NewMember {
            email: None,
            subject: Some(sub.clone()),
            role: MemberRole::Member,
            projects: None,
        },
        "op",
    )
    .await
    .unwrap();
    // An embed identity with the same subject doesn't take the row.
    let embed = store
        .operator()
        .upsert_identity("embed", &sub, None, None)
        .await
        .unwrap();
    assert!(ts
        .member_for_identity(&embed, None, None)
        .await
        .unwrap()
        .is_none());
    // The IdP identity still gets it.
    let idp = store
        .operator()
        .upsert_identity(ISS, &sub, None, None)
        .await
        .unwrap();
    let m = ts
        .member_for_identity(&idp, Some(ISS), None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m.identity_id, Some(idp.id));
}

#[tokio::test]
async fn only_the_verified_email_links() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let ts = store.tenant(t);
    let email = format!("{}@acme.test", uniq("bo"));
    ts.add_member(&by_email(&email, MemberRole::Member), "op")
        .await
        .unwrap();
    // The stored email is the member's, but this sign-in verified none.
    let id = store
        .operator()
        .upsert_identity(ISS, &uniq("s"), Some(&email), None)
        .await
        .unwrap();
    assert!(ts
        .member_for_identity(&id, Some(ISS), None)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn members_are_tenant_scoped() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let (a, b) = (
        pg_test::new_tenant(&store).await,
        pg_test::new_tenant(&store).await,
    );
    let email = format!("{}@x.test", uniq("p"));
    let m = store
        .tenant(a)
        .add_member(&by_email(&email, MemberRole::Admin), "op")
        .await
        .unwrap();
    assert!(store.tenant(b).list_members().await.unwrap().is_empty());
    let r = store.tenant(b).remove_member(m.id).await;
    assert!(matches!(r, Err(StoreError::NotFound(_))), "{r:?}");
    let id = store
        .operator()
        .upsert_identity(ISS, &uniq("s"), Some(&email), None)
        .await
        .unwrap();
    assert!(store
        .tenant(b)
        .member_for_identity(&id, Some(ISS), id.email.as_deref())
        .await
        .unwrap()
        .is_none());
    // Sessions too: a token made for A isn't valid at B.
    store
        .tenant(a)
        .member_for_identity(&id, Some(ISS), id.email.as_deref())
        .await
        .unwrap()
        .unwrap();
    let (tok, _) = store.tenant(a).create_session(id.id).await.unwrap();
    assert!(store.tenant(a).session(&tok).await.unwrap().is_some());
    assert!(store.tenant(b).session(&tok).await.unwrap().is_none());
}

#[tokio::test]
async fn removing_a_member_ends_sessions_and_grants() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let ts = store.tenant(t);
    let p = project(&store, t).await;
    let email = format!("{}@acme.test", uniq("a"));
    let m = ts
        .add_member(&by_email(&email, MemberRole::Member), "op")
        .await
        .unwrap();
    let id = store
        .operator()
        .upsert_identity(ISS, &uniq("s"), Some(&email), None)
        .await
        .unwrap();
    ts.member_for_identity(&id, Some(ISS), id.email.as_deref())
        .await
        .unwrap()
        .unwrap();
    let (tok, csrf) = ts.create_session(id.id).await.unwrap();
    let (who, member, c, from_link) = ts.session(&tok).await.unwrap().unwrap();
    assert_eq!((who.id, member.id, c), (id.id, m.id, csrf));
    assert!(!from_link);
    let (link_tok, _) = ts.create_link_session(id.id).await.unwrap();
    assert!(ts.session(&link_tok).await.unwrap().unwrap().3);
    let g = grant(&store, t, p, id.id).await;

    ts.remove_member(m.id).await.unwrap();
    assert!(ts.session(&tok).await.unwrap().is_none());
    assert!(!grant_exists(&store, &g).await);
}

#[tokio::test]
async fn narrowing_projects_revokes_grants() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let ts = store.tenant(t);
    let (p1, p2) = (project(&store, t).await, project(&store, t).await);
    let email = format!("{}@acme.test", uniq("a"));
    let m = ts
        .add_member(&by_email(&email, MemberRole::Admin), "op")
        .await
        .unwrap();
    let id = store
        .operator()
        .upsert_identity(ISS, &uniq("s"), Some(&email), None)
        .await
        .unwrap();
    ts.member_for_identity(&id, Some(ISS), id.email.as_deref())
        .await
        .unwrap()
        .unwrap();
    let (g1, g2) = (
        grant(&store, t, p1, id.id).await,
        grant(&store, t, p2, id.id).await,
    );
    // Admin → member of p1 only: the p2 grant goes.
    let m2 = ts
        .update_member(
            m.id,
            &MemberPatch {
                role: Some(MemberRole::Member),
                projects: Some(Some(vec![p1])),
            },
        )
        .await
        .unwrap();
    assert_eq!(m2.projects, Some(vec![p1]));
    assert!(grant_exists(&store, &g1).await);
    assert!(!grant_exists(&store, &g2).await);
    assert!(m2.can_use(p1) && !m2.can_use(p2));
}

#[tokio::test]
async fn sessions_expire_idle_and_absolute() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let ts = store.tenant(t);
    let email = format!("{}@acme.test", uniq("a"));
    ts.add_member(&by_email(&email, MemberRole::Member), "op")
        .await
        .unwrap();
    let id = store
        .operator()
        .upsert_identity(ISS, &uniq("s"), Some(&email), None)
        .await
        .unwrap();
    ts.member_for_identity(&id, Some(ISS), id.email.as_deref())
        .await
        .unwrap()
        .unwrap();
    let pool = pg_test::operator_pool(&store);
    let set = |tok: String, created: chrono::DateTime<Utc>, seen: chrono::DateTime<Utc>| async move {
        sqlx::query(
            "UPDATE portal_sessions SET created_at = $1, last_seen_at = $2 WHERE token_hash = $3",
        )
        .bind(created)
        .bind(seen)
        .bind(forge_store::key_hash(&tok))
        .execute(pool)
        .await
        .unwrap();
    };
    let now = Utc::now();
    let (idle, _) = ts.create_session(id.id).await.unwrap();
    set(
        idle.clone(),
        now - Duration::hours(13),
        now - Duration::hours(13),
    )
    .await;
    assert!(ts.session(&idle).await.unwrap().is_none());
    let (old, _) = ts.create_session(id.id).await.unwrap();
    set(
        old.clone(),
        now - Duration::days(8),
        now - Duration::minutes(1),
    )
    .await;
    assert!(ts.session(&old).await.unwrap().is_none());
    let (live, _) = ts.create_session(id.id).await.unwrap();
    set(
        live.clone(),
        now - Duration::days(6),
        now - Duration::hours(11),
    )
    .await;
    assert!(ts.session(&live).await.unwrap().is_some());
    ts.delete_session(&live).await.unwrap();
    assert!(ts.session(&live).await.unwrap().is_none());
}

#[tokio::test]
async fn pending_is_single_use_and_expires() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let ts = store.tenant(t);
    let id = ts
        .put_pending("handoff", &json!({ "x": 1 }), Duration::seconds(60))
        .await
        .unwrap();
    // Wrong kind doesn't consume it.
    assert!(ts.take_pending("embed", &id).await.unwrap().is_none());
    assert_eq!(
        ts.take_pending("handoff", &id).await.unwrap(),
        Some(json!({ "x": 1 }))
    );
    assert!(ts.take_pending("handoff", &id).await.unwrap().is_none());

    let gone = ts
        .put_pending("code", &json!({}), Duration::seconds(-1))
        .await
        .unwrap();
    assert!(ts.take_pending("code", &gone).await.unwrap().is_none());

    // Another tenant can't take it; the operator lookup finds the tenant.
    let other = store.tenant(pg_test::new_tenant(&store).await);
    let login = ts
        .put_pending("login", &json!({ "next": "/" }), Duration::minutes(10))
        .await
        .unwrap();
    assert!(other.take_pending("login", &login).await.unwrap().is_none());
    let (tenant, data) = store
        .operator()
        .take_pending_any("login", &login)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((tenant, data), (t, json!({ "next": "/" })));
    assert!(store
        .operator()
        .take_pending_any("login", &login)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn audit_lists_newest_first() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let op = store.operator();
    op.record_audit(
        "op:ci",
        "member.add",
        Some(t),
        Some("alice"),
        &json!({ "role": "admin" }),
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    op.record_audit("op:ci", "member.remove", Some(t), Some("alice"), &json!({}))
        .await
        .unwrap();
    let rows = op.list_audit(Some(t), 10).await.unwrap();
    let actions: Vec<_> = rows.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(actions, ["member.remove", "member.add"]);
    assert_eq!(rows[1].details, json!({ "role": "admin" }));
    assert_eq!(rows[0].tenant_id, Some(t));
    assert_eq!(op.list_audit(Some(t), 1).await.unwrap().len(), 1);
    assert!(op.list_audit(None, 500).await.unwrap().len() >= 2);
}
