//! Who owns each secret of a project on Postgres, and the operator's values.
#![cfg(feature = "pg")]

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use forge_core::{ProjectInput, Rollout, SecretOwner, TenantId};
use forge_store::{
    pg_test, BundleParts, ConflictPolicy, NewTemplate, OwnerChange, ProjectSecret, Seal,
    SecretPlace, Store, StoreError, TemplateSync, TenantStore,
};
use serde_json::json;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use SecretOwner::{Operator, Tenant};

const NAME: &str = env!("CARGO_CRATE_NAME");

/// A new tenant with one project: tenant, its store, the project.
async fn setup(s: &Store) -> (TenantId, TenantStore, Uuid) {
    let t = pg_test::new_tenant(s).await;
    let ts = s.tenant(t);
    let p = project(&ts, "Orders").await;
    (t, ts, p)
}

async fn project(ts: &TenantStore, name: &str) -> Uuid {
    let input = ProjectInput {
        name: name.into(),
        slug: None,
    };
    ts.create_project(&input).await.unwrap().id
}

/// An auth config of `p` that uses `sealed:{secret}`.
async fn uses(ts: &TenantStore, p: Uuid, secret: &str) -> Uuid {
    let input = serde_json::from_value(json!({
        "name": secret, "kind": { "type": "bearer" }, "secret_ref": format!("sealed:{secret}")
    }))
    .unwrap();
    ts.create_auth_config(p, &input).await.unwrap().id
}

fn owners(list: &[(&str, SecretOwner)]) -> BTreeMap<String, SecretOwner> {
    list.iter().map(|(n, o)| ((*n).to_owned(), *o)).collect()
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|n| (*n).to_owned()).collect()
}

fn value(name: &str, bytes: &'static [u8]) -> Vec<(String, Seal)> {
    vec![(name.to_owned(), Box::new(move |_, _| bytes.to_vec()))]
}

async fn put(ts: &TenantStore, place: SecretPlace, name: &str, bytes: &[u8]) -> i32 {
    ts.put_secret_in(place, name, |_, _| bytes.to_vec(), Some("t"))
        .await
        .unwrap()
}

async fn read(ts: &TenantStore, place: SecretPlace, name: &str) -> Option<Vec<u8>> {
    let row = ts.active_secret_in(place, name).await.unwrap();
    row.map(|r| r.ciphertext)
}

/// Makes `name` the operator's in `p`.
async fn take(ts: &TenantStore, p: Uuid, name: &str) {
    ts.save_secret_owners(p, None, &owners(&[(name, Operator)]), vec![], None)
        .await
        .unwrap();
}

async fn listed(ts: &TenantStore, p: Uuid, name: &str) -> ProjectSecret {
    let all = ts.project_secrets(p).await.unwrap();
    all.into_iter().find(|s| s.name == name).unwrap()
}

/// Rows of the operator's values of `p`, of any status.
async fn operator_rows(s: &Store, p: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM operator_secrets WHERE project_id = $1")
        .bind(p.to_string())
        .fetch_one(pg_test::operator_pool(s))
        .await
        .unwrap()
}

fn is_no_project<T: std::fmt::Debug>(r: Result<T, StoreError>) {
    assert!(matches!(r, Err(StoreError::NotFound("project"))), "{r:?}");
}

#[tokio::test]
async fn projects_default_to_tenant_owned() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    let o = ts.secret_owners(p).await.unwrap();
    assert_eq!((o.new, o.named.len()), (Tenant, 0));
    assert_eq!(o.of("ANY"), Tenant);
    assert!(!ts.provider_managed(p).await.unwrap());

    uses(&ts, p, "KEY").await;
    uses(&ts, p, "OTHER").await;
    put(&ts, SecretPlace::Tenant, "KEY", b"t").await;
    put(&ts, SecretPlace::Tenant, "UNRELATED", b"t").await;
    let set = listed(&ts, p, "KEY").await;
    assert_eq!((set.owner, set.set, set.used), (Tenant, true, true));
    // Only whether the tenant's own secret is set is told.
    assert_eq!(
        (set.version, set.set_at, set.restorable_until),
        (None, None, None)
    );
    assert!(!listed(&ts, p, "OTHER").await.set);
    assert_eq!(ts.project_secrets(p).await.unwrap().len(), 2);
}

#[tokio::test]
async fn same_name_two_places() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    let (tenant, own) = (SecretPlace::Tenant, SecretPlace::Project(p));
    take(&ts, p, "KEY").await;
    assert_eq!(put(&ts, tenant, "KEY", b"theirs").await, 1);
    assert_eq!(read(&ts, own, "KEY").await, None);
    assert_eq!(put(&ts, own, "KEY", b"mine").await, 1);
    assert_eq!(read(&ts, tenant, "KEY").await.unwrap(), b"theirs");
    assert_eq!(read(&ts, own, "KEY").await.unwrap(), b"mine");
    // The old methods mean the tenant's place.
    assert_eq!(
        ts.active_secret("KEY").await.unwrap().unwrap().ciphertext,
        b"theirs"
    );

    assert_eq!(put(&ts, own, "KEY", b"mine2").await, 2);
    let prev = ts.previous_secret_in(own, "KEY").await.unwrap().unwrap();
    assert_eq!((prev.version, &*prev.ciphertext), (1, &b"mine"[..]));
    assert!(ts
        .previous_secret_in(tenant, "KEY")
        .await
        .unwrap()
        .is_none());
    let versions = ts.secret_versions_in(own, "KEY").await.unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].created_by.as_deref(), Some("t"));
    assert!(versions[1].restorable_until.is_some());
    assert_eq!(ts.secret_versions_in(tenant, "KEY").await.unwrap().len(), 1);

    assert!(ts.delete_secret_in(own, "KEY").await.unwrap());
    assert!(!ts.delete_secret_in(own, "KEY").await.unwrap());
    assert_eq!(read(&ts, tenant, "KEY").await.unwrap(), b"theirs");
    put(&ts, own, "KEY", b"mine3").await;
    assert!(ts.delete_secret_in(tenant, "KEY").await.unwrap());
    assert_eq!(read(&ts, own, "KEY").await.unwrap(), b"mine3");
}

#[tokio::test]
async fn operator_value_needs_an_operator_owner() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    let r = ts
        .put_secret_in(SecretPlace::Project(p), "KEY", |_, _| vec![1], None)
        .await;
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
    assert_eq!(operator_rows(&s, p).await, 0);
    let r = ts
        .put_secret_in(SecretPlace::Project(p), "bad name", |_, _| vec![1], None)
        .await;
    assert!(matches!(r, Err(StoreError::Validation(_))), "{r:?}");
}

#[tokio::test]
async fn owner_and_value_are_saved_together() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    uses(&ts, p, "DB_URL").await;
    ts.save_secret_owners(
        p,
        None,
        &owners(&[("DB_URL", Operator)]),
        value("DB_URL", b"mine"),
        Some("ops"),
    )
    .await
    .unwrap();
    let got = listed(&ts, p, "DB_URL").await;
    assert_eq!((got.owner, got.set, got.version), (Operator, true, Some(1)));
    assert!(got.set_at.is_some());
    assert_eq!(got.restorable_until, None);
    assert!(ts.provider_managed(p).await.unwrap());
    put(&ts, SecretPlace::Project(p), "DB_URL", b"next").await;
    let got = listed(&ts, p, "DB_URL").await;
    assert_eq!(got.version, Some(2));
    assert!(got.restorable_until.is_some());

    // A value for a tenant-owned name saves nothing.
    let r = ts
        .save_secret_owners(
            p,
            Some(Operator),
            &owners(&[("CRM", Tenant), ("DB_URL", Tenant)]),
            value("CRM", b"x"),
            None,
        )
        .await;
    assert!(matches!(r, Err(StoreError::Validation(_))), "{r:?}");
    let o = ts.secret_owners(p).await.unwrap();
    assert_eq!((o.new, o.named), (Tenant, owners(&[("DB_URL", Operator)])));
    assert_eq!(operator_rows(&s, p).await, 2);
}

#[tokio::test]
async fn giving_it_to_the_tenant_deletes_every_version() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    let auth = uses(&ts, p, "KEY").await;
    let own = SecretPlace::Project(p);
    take(&ts, p, "KEY").await;
    put(&ts, own, "KEY", b"one").await;
    put(&ts, own, "KEY", b"two").await;
    assert_eq!(operator_rows(&s, p).await, 2);
    let before = updated(&ts, p, auth).await;
    tick().await;
    ts.save_secret_owners(p, None, &owners(&[("KEY", Tenant)]), vec![], None)
        .await
        .unwrap();
    assert_eq!(operator_rows(&s, p).await, 0);
    // What was built from the operator's value goes too.
    assert!(updated(&ts, p, auth).await > before);
    take(&ts, p, "KEY").await;
    let got = listed(&ts, p, "KEY").await;
    assert_eq!((got.owner, got.set), (Operator, false));
}

#[tokio::test]
async fn taking_it_over_keeps_the_tenants_value() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    let auth = uses(&ts, p, "KEY").await;
    put(&ts, SecretPlace::Tenant, "KEY", b"theirs").await;
    let before = updated(&ts, p, auth).await;
    tick().await;
    take(&ts, p, "KEY").await;
    assert!(updated(&ts, p, auth).await > before);
    assert_eq!(
        ts.active_secret("KEY").await.unwrap().unwrap().ciphertext,
        b"theirs"
    );
    let got = listed(&ts, p, "KEY").await;
    assert_eq!((got.owner, got.set, got.version), (Operator, false, None));

    let stored = ts.secret_owners(p).await.unwrap();
    let set = ts.set_secrets(Some(p), &stored).await.unwrap();
    assert_eq!(set, names(&[]));
    put(&ts, SecretPlace::Project(p), "KEY", b"mine").await;
    let set = ts.set_secrets(Some(p), &stored).await.unwrap();
    assert_eq!(set, names(&["KEY"]));
    // Without a project there are no operator values.
    let set = ts.set_secrets(None, &stored).await.unwrap();
    assert_eq!(set, names(&[]));
    let set = ts.set_secrets(None, &Default::default()).await.unwrap();
    assert_eq!(set, names(&["KEY"]));
}

#[tokio::test]
async fn changing_new_keeps_owners_in_use() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    uses(&ts, p, "OLD").await;
    let conn = serde_json::from_value(
        json!({ "name": "shop", "driver": "postgres", "dsn_ref": "sealed:DSN" }),
    )
    .unwrap();
    ts.create_connection(p, &conn).await.unwrap();
    ts.save_secret_owners(p, Some(Operator), &BTreeMap::new(), vec![], None)
        .await
        .unwrap();
    let o = ts.secret_owners(p).await.unwrap();
    assert_eq!((o.of("OLD"), o.of("DSN")), (Tenant, Tenant));
    assert_eq!((o.new, o.of("LATER")), (Operator, Operator));
    assert!(ts.provider_managed(p).await.unwrap());

    // And back: what was the operator's stays the operator's.
    uses(&ts, p, "LATER").await;
    ts.save_secret_owners(p, Some(Tenant), &BTreeMap::new(), vec![], None)
        .await
        .unwrap();
    let o = ts.secret_owners(p).await.unwrap();
    assert_eq!((o.of("LATER"), o.of("NEWEST")), (Operator, Tenant));
}

#[tokio::test]
async fn unused_operator_secret_is_listed() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    // Put while new secrets went to the operator, never named.
    ts.save_secret_owners(p, Some(Operator), &BTreeMap::new(), vec![], None)
        .await
        .unwrap();
    put(&ts, SecretPlace::Project(p), "GONE", b"mine").await;
    let got = listed(&ts, p, "GONE").await;
    assert_eq!((got.owner, got.set, got.used), (Operator, true, false));
    // It keeps its owner and value when new secrets go to the tenant.
    ts.save_secret_owners(p, Some(Tenant), &BTreeMap::new(), vec![], None)
        .await
        .unwrap();
    let got = listed(&ts, p, "GONE").await;
    assert_eq!((got.owner, got.set, got.used), (Operator, true, false));
}

#[tokio::test]
async fn projects_keep_separate_operator_values() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    let q = project(&ts, "Billing").await;
    let (at_p, at_q) = (SecretPlace::Project(p), SecretPlace::Project(q));
    for (project, place, bytes) in [(p, at_p, &b"of-p"[..]), (q, at_q, &b"of-q"[..])] {
        uses(&ts, project, "KEY").await;
        take(&ts, project, "KEY").await;
        put(&ts, place, "KEY", bytes).await;
    }
    put(&ts, at_q, "KEY", b"of-q2").await;
    for (project, place, bytes, version) in [(p, at_p, &b"of-p"[..], 1), (q, at_q, b"of-q2", 2)] {
        assert_eq!(read(&ts, place, "KEY").await.unwrap(), bytes);
        let versions = ts.secret_versions_in(place, "KEY").await.unwrap();
        assert_eq!(versions.len(), usize::try_from(version).unwrap());
        assert_eq!(versions[0].version, version);
        let got = listed(&ts, project, "KEY").await;
        assert_eq!((got.set, got.version), (true, Some(version)));
        assert_eq!(got.restorable_until.is_some(), version == 2);
        let owners = ts.secret_owners(project).await.unwrap();
        let set = ts.set_secrets(Some(project), &owners).await.unwrap();
        assert_eq!(set, names(&["KEY"]));
    }

    // Neither deleting p's value nor giving the name away touches q's.
    assert!(ts.delete_secret_in(at_p, "KEY").await.unwrap());
    assert_eq!(read(&ts, at_q, "KEY").await.unwrap(), b"of-q2");
    assert!(!listed(&ts, p, "KEY").await.set);
    put(&ts, at_p, "KEY", b"again").await;
    ts.save_secret_owners(p, None, &owners(&[("KEY", Tenant)]), vec![], None)
        .await
        .unwrap();
    assert_eq!(read(&ts, at_p, "KEY").await, None);
    assert_eq!(read(&ts, at_q, "KEY").await.unwrap(), b"of-q2");
    assert_eq!(operator_rows(&s, q).await, 2);
    assert_eq!(listed(&ts, q, "KEY").await.owner, Operator);
}

#[tokio::test]
async fn deleting_a_project_removes_its_owners_and_values() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    take(&ts, p, "KEY").await;
    put(&ts, SecretPlace::Project(p), "KEY", b"mine").await;
    let owner_rows = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM project_secret_owners WHERE project_id = $1",
        )
        .bind(p.to_string())
        .fetch_one(pg_test::operator_pool(&s))
        .await
        .unwrap()
    };
    assert_eq!((owner_rows().await, operator_rows(&s, p).await), (1, 1));
    ts.delete_project(p).await.unwrap();
    assert_eq!((owner_rows().await, operator_rows(&s, p).await), (0, 0));
}

#[tokio::test]
async fn putting_touches_a_connection_that_uses_it() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    let input = serde_json::from_value(
        json!({ "name": "shop", "driver": "postgres", "dsn_ref": "sealed:DSN" }),
    )
    .unwrap();
    let id = ts.create_connection(p, &input).await.unwrap().id;
    take(&ts, p, "DSN").await;
    let before = ts.get_connection(p, id).await.unwrap().updated_at;
    tick().await;
    put(&ts, SecretPlace::Project(p), "DSN", b"mine").await;
    assert!(ts.get_connection(p, id).await.unwrap().updated_at > before);
}

#[tokio::test]
async fn an_invalid_name_is_reported_under_secrets() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    for r in [
        ts.save_secret_owners(p, None, &owners(&[("bad name", Operator)]), vec![], None)
            .await,
        ts.save_secret_owners(p, None, &BTreeMap::new(), value("bad name", b"x"), None)
            .await,
    ] {
        match r {
            Err(StoreError::Validation(e)) => assert!(e.has("secrets.bad name"), "{e}"),
            other => panic!("{other:?}"),
        }
    }
}

async fn tick() {
    // Timestamps are kept to the millisecond.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
}

async fn updated(ts: &TenantStore, p: Uuid, auth: Uuid) -> DateTime<Utc> {
    ts.get_auth_config(p, auth).await.unwrap().updated_at
}

#[tokio::test]
async fn putting_touches_only_its_project() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    let q = project(&ts, "Billing").await;
    let (a, b) = (uses(&ts, p, "KEY").await, uses(&ts, q, "KEY").await);
    take(&ts, p, "KEY").await;
    let (was_a, was_b) = (updated(&ts, p, a).await, updated(&ts, q, b).await);
    tick().await;
    put(&ts, SecretPlace::Project(p), "KEY", b"mine").await;
    let put_a = updated(&ts, p, a).await;
    assert!(put_a > was_a);
    assert_eq!(updated(&ts, q, b).await, was_b);
    tick().await;
    ts.delete_secret_in(SecretPlace::Project(p), "KEY")
        .await
        .unwrap();
    assert!(updated(&ts, p, a).await > put_a);
    assert_eq!(updated(&ts, q, b).await, was_b);
}

#[tokio::test]
async fn another_tenant_sees_nothing() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, a, p) = setup(&s).await;
    let (_, b, _) = setup(&s).await;
    uses(&a, p, "KEY").await;
    a.save_secret_owners(
        p,
        Some(Operator),
        &owners(&[("KEY", Operator)]),
        value("KEY", b"mine"),
        None,
    )
    .await
    .unwrap();
    let own = SecretPlace::Project(p);

    let o = b.secret_owners(p).await.unwrap();
    assert_eq!((o.new, o.named.len()), (Tenant, 0));
    assert!(!b.provider_managed(p).await.unwrap());
    assert!(b.project_secrets(p).await.unwrap().is_empty());
    let mine = a.secret_owners(p).await.unwrap();
    assert!(b.set_secrets(Some(p), &mine).await.unwrap().is_empty());
    assert_eq!(read(&b, own, "KEY").await, None);
    assert!(b.previous_secret_in(own, "KEY").await.unwrap().is_none());
    assert!(b.secret_versions_in(own, "KEY").await.unwrap().is_empty());
    for table in ["operator_secrets", "project_secret_owners"] {
        let mut tx = pg_test::app_pool(&s).begin().await.unwrap();
        sqlx::query("SELECT set_config('app.tenant_id', $1, true)")
            .bind(b.tenant().0.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }

    is_no_project(b.put_secret_in(own, "KEY", |_, _| vec![1], None).await);
    is_no_project(b.delete_secret_in(own, "KEY").await);
    is_no_project(
        b.save_secret_owners(p, None, &owners(&[("KEY", Tenant)]), vec![], None)
            .await,
    );
    is_no_project(
        a.save_secret_owners(Uuid::new_v4(), None, &BTreeMap::new(), vec![], None)
            .await,
    );
    assert_eq!(read(&a, own, "KEY").await.unwrap(), b"mine");
}

#[tokio::test]
async fn sql_functions_follow_the_owner() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (t, ts, p) = setup(&s).await;
    let ask = || async {
        sqlx::query_as::<_, (String, bool)>(
            "SELECT project_secret_owner($2, $3), project_secret_set($1, $2, $3)",
        )
        .bind(t.0.to_string())
        .bind(p.to_string())
        .bind("KEY")
        .fetch_one(pg_test::operator_pool(&s))
        .await
        .unwrap()
    };
    assert_eq!(ask().await, ("tenant".into(), false));
    put(&ts, SecretPlace::Tenant, "KEY", b"theirs").await;
    assert_eq!(ask().await, ("tenant".into(), true));
    ts.save_secret_owners(p, Some(Operator), &BTreeMap::new(), vec![], None)
        .await
        .unwrap();
    // No fallback to the tenant's value.
    assert_eq!(ask().await, ("operator".into(), false));
    put(&ts, SecretPlace::Project(p), "KEY", b"mine").await;
    ts.delete_secret("KEY").await.unwrap();
    assert_eq!(ask().await, ("operator".into(), true));
    ts.save_secret_owners(p, None, &owners(&[("KEY", Tenant)]), vec![], None)
        .await
        .unwrap();
    assert_eq!(ask().await, ("tenant".into(), false));
}

#[tokio::test]
async fn rotation_covers_operator_values() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (t, ts, p) = setup(&s).await;
    let own = SecretPlace::Project(p);
    take(&ts, p, "MINE").await;
    put(&ts, SecretPlace::Tenant, "THEIRS", b"a").await;
    put(&ts, own, "MINE", b"b").await;
    let op = s.operator();
    let rows = op.sealed_rows(t).await.unwrap();
    let found: BTreeSet<String> = rows.iter().map(|r| r.name.clone()).collect();
    assert_eq!(found, names(&["MINE", "THEIRS"]));
    let resealed: Vec<_> = rows
        .iter()
        .map(|r| (r.id, r.ciphertext.clone(), b"new".to_vec()))
        .collect();
    let new = (vec![1u8; 32], "test".to_owned());
    for (row, left) in rows.iter().zip(&resealed) {
        let without: Vec<_> = resealed.iter().filter(|r| r.0 != left.0).cloned().collect();
        let r = op.rotate_data_key(t, &[0; 32], &new, &without).await;
        assert!(matches!(r, Err(StoreError::Conflict(_))), "{}", row.name);
    }
    assert_eq!(read(&ts, own, "MINE").await.unwrap(), b"b");
    op.rotate_data_key(t, &[0; 32], &new, &resealed)
        .await
        .unwrap();
    assert_eq!(read(&ts, own, "MINE").await.unwrap(), b"new");
    assert_eq!(
        read(&ts, SecretPlace::Tenant, "THEIRS").await.unwrap(),
        b"new"
    );
}

/// The tenant's replaced versions, in either table.
async fn previous_rows(s: &Store, t: TenantId) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM tenant_secrets WHERE tenant_id = $1 AND status = 'previous') \
         + (SELECT count(*) FROM operator_secrets WHERE tenant_id = $1 AND status = 'previous')",
    )
    .bind(t.0.to_string())
    .fetch_one(pg_test::operator_pool(s))
    .await
    .unwrap()
}

#[tokio::test]
async fn prune_covers_operator_values() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (t, ts, p) = setup(&s).await;
    take(&ts, p, "KEY").await;
    let places = [SecretPlace::Tenant, SecretPlace::Project(p)];
    for place in places {
        put(&ts, place, "KEY", b"one").await;
        put(&ts, place, "KEY", b"two").await;
    }
    assert_eq!(previous_rows(&s, t).await, 2);
    // Only these rows were replaced long enough ago: a later cutoff would
    // also take those of tests running beside this one.
    for table in ["tenant_secrets", "operator_secrets"] {
        sqlx::query(&format!(
            "UPDATE {table} SET superseded_at = $2 WHERE tenant_id = $1 AND status = 'previous'"
        ))
        .bind(t.0.to_string())
        .bind(Utc::now() - chrono::Duration::days(8))
        .execute(pg_test::operator_pool(&s))
        .await
        .unwrap();
    }
    let week_ago = Utc::now() - chrono::Duration::days(7);
    s.operator()
        .prune_superseded_secrets(week_ago)
        .await
        .unwrap();
    assert_eq!(previous_rows(&s, t).await, 0);
    for place in places {
        assert!(ts.previous_secret_in(place, "KEY").await.unwrap().is_none());
        assert_eq!(read(&ts, place, "KEY").await.unwrap(), b"two");
    }
}

/// A tenant and project made before 0029; then 0029, run by a schema owner
/// with no special rights.
#[tokio::test]
async fn migration_0029_keeps_existing_projects() {
    let Some((old, owner)) = pg_test::store_until(NAME, 28).await else {
        return;
    };
    let (t, ts, p) = setup(&old).await;
    uses(&ts, p, "KEY").await;
    let mut c = PgConnection::connect(&owner).await.unwrap();
    // Row-level security is forced, so it binds a plain owner too.
    sqlx::raw_sql(
        "GRANT ALL ON SCHEMA public TO forge_app; \
         ALTER TABLE tenants OWNER TO forge_app; \
         ALTER TABLE projects OWNER TO forge_app; \
         ALTER TABLE admin_audit OWNER TO forge_app; \
         SET ROLE forge_app;",
    )
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../migrations-pg/0029_secret_owners.sql"
    ))
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../migrations-pg/0030_tenant_changed.sql"
    ))
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::raw_sql("RESET ROLE").execute(&mut c).await.unwrap();

    let o = ts.secret_owners(p).await.unwrap();
    assert_eq!((o.new, o.named.len()), (Tenant, 0));
    assert!(!ts.tenant_changed(p).await.unwrap());
    assert!(!listed(&ts, p, "KEY").await.set);
    take(&ts, p, "KEY").await;
    put(&ts, SecretPlace::Project(p), "KEY", b"mine").await;
    assert_eq!(old.operator().sealed_rows(t).await.unwrap().len(), 1);
}

/// Makes `p` an instance of a new template.
async fn instance(s: &Store, ts: &TenantStore, p: Uuid) -> Uuid {
    let slug = format!("tpl{}", &Uuid::new_v4().simple().to_string()[..10]);
    let new = NewTemplate {
        slug,
        name: "CRM".into(),
        description: None,
        rollout: Rollout::Manual,
        stage: None,
    };
    let t = s.operator().create_template(&new).await.unwrap().id;
    ts.create_instance(p, t, 1, &Default::default(), None, false)
        .await
        .unwrap();
    t
}

/// Syncs a release with one auth config and one connection per `(name, secret)`.
async fn release(
    ts: &TenantStore,
    p: Uuid,
    template: Uuid,
    auths: &[(&str, &str)],
    conns: &[(&str, &str)],
    dry_run: bool,
) {
    let auths: Vec<_> = auths
        .iter()
        .map(|(name, secret)| {
            serde_json::from_value(json!({
                "name": name, "kind": { "type": "bearer" }, "secret_ref": format!("sealed:{secret}")
            }))
            .unwrap()
        })
        .collect();
    let conns: Vec<_> = conns
        .iter()
        .map(|(name, secret)| {
            serde_json::from_value(json!({
                "name": name, "driver": "postgres", "dsn_ref": format!("sealed:{secret}")
            }))
            .unwrap()
        })
        .collect();
    let sync = TemplateSync {
        template_id: template,
        version: 1,
        variables: &Default::default(),
        auths: &auths,
        conns: &conns,
        tools: &[],
        resources: &[],
        prompts: &[],
        keep_removed: false,
        dry_run,
        expect: None,
    };
    ts.sync_template(p, &sync).await.unwrap();
}

#[tokio::test]
async fn dropped_secret_keeps_its_owner() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    let t = instance(&s, &ts, p).await;
    let auths = [("gone", "GONE"), ("moved", "OLD"), ("stays", "STAYS")];
    let conns = [("db", "DB")];
    release(&ts, p, t, &auths, &conns, false).await;

    // `GONE` and `DB` lose their user, `OLD` is replaced.
    let next = [("moved", "NEW"), ("stays", "STAYS")];
    release(&ts, p, t, &next, &[], true).await;
    assert!(ts.secret_owners(p).await.unwrap().named.is_empty());
    release(&ts, p, t, &next, &[], false).await;
    let kept = ts.secret_owners(p).await.unwrap().named;
    assert_eq!(
        kept,
        owners(&[("DB", Tenant), ("GONE", Tenant), ("OLD", Tenant)])
    );

    // New secrets go to the operator now, and the release is rolled back.
    ts.save_secret_owners(p, Some(Operator), &BTreeMap::new(), vec![], None)
        .await
        .unwrap();
    release(&ts, p, t, &auths, &conns, false).await;
    for name in ["DB", "GONE", "OLD", "STAYS"] {
        assert_eq!(listed(&ts, p, name).await.owner, Tenant, "{name}");
    }

    // The other way: a name the operator got by default.
    let more = [("gone", "GONE"), ("added", "ADDED")];
    release(&ts, p, t, &more, &[], false).await;
    put(&ts, SecretPlace::Project(p), "ADDED", b"mine").await;
    release(&ts, p, t, &[("gone", "GONE")], &[], false).await;
    ts.save_secret_owners(p, Some(Tenant), &BTreeMap::new(), vec![], None)
        .await
        .unwrap();
    release(&ts, p, t, &more, &[], false).await;
    let added = listed(&ts, p, "ADDED").await;
    assert_eq!((added.owner, added.set), (Operator, true));
}

#[tokio::test]
async fn used_by_leaves_out_projects_the_operator_supplies() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, theirs) = setup(&s).await;
    let mine = project(&ts, "mine").await;
    uses(&ts, theirs, "TOKEN").await;
    let input = serde_json::from_value(json!({
        "name": "operators", "kind": { "type": "bearer" }, "secret_ref": "sealed:TOKEN"
    }))
    .unwrap();
    ts.create_auth_config(mine, &input).await.unwrap();
    take(&ts, mine, "TOKEN").await;
    put(&ts, SecretPlace::Tenant, "TOKEN", b"theirs").await;

    let listed = ts.list_secrets().await.unwrap();
    assert_eq!(listed[0].used_by, ["TOKEN"]);
}

#[tokio::test]
async fn import_and_owners_are_saved_together() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    uses(&ts, p, "KEY").await;
    let change = || OwnerChange {
        new: Some(Operator),
        named: owners(&[("NEXT", Operator)]),
        values: value("NEXT", b"mine"),
        by: None,
    };
    let import = |kept: &str, policy, change| {
        let auth = |name: &str, secret: &str| {
            serde_json::from_value(json!({
                "name": name, "kind": { "type": "bearer" },
                "secret_ref": format!("sealed:{secret}")
            }))
            .unwrap()
        };
        let auths = [auth("next", "NEXT"), auth("KEY", kept)];
        let ts = &ts;
        async move {
            let parts = BundleParts {
                auths: &auths,
                conns: &[],
                tools: &[],
                resources: &[],
                prompts: &[],
            };
            ts.import_bundle_with_owners(p, &parts, policy, change)
                .await
        }
    };
    let before = ts.secret_owners(p).await.unwrap();
    let unchanged = async || {
        assert_eq!(ts.secret_owners(p).await.unwrap(), before);
        assert_eq!(operator_rows(&s, p).await, 0);
        assert_eq!(ts.list_auth_configs(p).await.unwrap().len(), 1);
    };

    // The import is refused: `KEY` is there with another secret.
    let refused = import("OTHER", ConflictPolicy::Fail, change()).await;
    assert!(
        matches!(refused, Err(StoreError::Conflict(_))),
        "{refused:?}"
    );
    unchanged().await;

    // The change is refused: a value for a name the tenant owns.
    let theirs = OwnerChange {
        named: owners(&[("NEXT", Tenant)]),
        ..change()
    };
    let refused = import("KEY", ConflictPolicy::Fail, theirs).await;
    assert!(
        matches!(refused, Err(StoreError::Validation(_))),
        "{refused:?}"
    );
    unchanged().await;

    // The name in use before keeps its owner.
    import("KEY", ConflictPolicy::Fail, change()).await.unwrap();
    let after = ts.secret_owners(p).await.unwrap();
    assert_eq!(after.new, Operator);
    assert_eq!(after.named, owners(&[("KEY", Tenant), ("NEXT", Operator)]));
    let place = SecretPlace::Project(p);
    assert_eq!(read(&ts, place, "NEXT").await.unwrap(), b"mine");
}

#[tokio::test]
async fn new_project_and_its_owners_are_saved_together() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, _) = setup(&s).await;
    let (home, _, src) = setup(&s).await;
    let lock = s.operator().lock_source(home, src).await.unwrap();
    let (template, _) = lock
        .publish(&Uuid::new_v4().to_string(), "{}")
        .await
        .unwrap();
    let change = |owner| OwnerChange {
        new: Some(Operator),
        named: owners(&[("KEY", owner), ("OTHER", Tenant)]),
        values: value("KEY", b"mine"),
        by: None,
    };
    for linked in [true, false] {
        let input = ProjectInput {
            name: format!("linked {linked}"),
            slug: None,
        };
        let make = async |change| {
            if linked {
                ts.create_linked_project(&input, template, src, Some(change))
                    .await
            } else {
                ts.create_project_with_owners(&input, change).await
            }
        };
        // Refused: a value for a name the tenant owns.
        let refused = make(change(Tenant)).await;
        assert!(
            matches!(refused, Err(StoreError::Validation(_))),
            "{refused:?}"
        );
        let there = ts.list_projects().await.unwrap();
        assert!(there.iter().all(|x| x.name != input.name), "{there:?}");

        let made = make(change(Operator)).await.unwrap().id;
        let after = ts.secret_owners(made).await.unwrap();
        assert_eq!(after.new, Operator);
        assert_eq!(after.named, change(Operator).named);
        let place = SecretPlace::Project(made);
        assert_eq!(read(&ts, place, "KEY").await.unwrap(), b"mine");
    }
}

/// An import a tenant admin made, of one auth config using `sealed:{secret}`.
async fn tenant_imports(ts: &TenantStore, p: Uuid, secret: &str) -> Result<(), StoreError> {
    let auth = serde_json::from_value(json!({
        "name": secret, "kind": { "type": "bearer" }, "secret_ref": format!("sealed:{secret}")
    }))
    .unwrap();
    let parts = BundleParts {
        auths: &[auth],
        conns: &[],
        tools: &[],
        resources: &[],
        prompts: &[],
    };
    ts.import_bundle_as_tenant(p, &parts, ConflictPolicy::Fail)
        .await
        .map(drop)
}

fn refused<T: std::fmt::Debug>(r: Result<T, StoreError>, why: &str) {
    assert!(
        matches!(&r, Err(StoreError::Conflict(m)) if m == why),
        "{r:?}"
    );
}

const TENANT_CHANGED: &str = "the tenant has added its own tools to this MCP server, \
     so its secrets can't be yours; share a new one instead";

#[tokio::test]
async fn a_tenants_project_takes_no_operator_secret() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, p) = setup(&s).await;
    assert!(!ts.tenant_changed(p).await.unwrap());
    tenant_imports(&ts, p, "KEY").await.unwrap();
    assert!(ts.tenant_changed(p).await.unwrap());

    let none = BTreeMap::new();
    let mine = owners(&[("KEY", Operator)]);
    let save = |new, named, values| ts.save_secret_owners(p, new, named, values, None);
    refused(save(None, &mine, vec![]).await, TENANT_CHANGED);
    refused(save(Some(Operator), &none, vec![]).await, TENANT_CHANGED);
    refused(save(None, &mine, value("KEY", b"v")).await, TENANT_CHANGED);
    let o = ts.secret_owners(p).await.unwrap();
    assert_eq!((o.new, o.named.len()), (Tenant, 0));
    assert_eq!(operator_rows(&s, p).await, 0);
    let theirs = owners(&[("KEY", Tenant)]);
    save(Some(Tenant), &theirs, vec![]).await.unwrap();

    // A value is refused whatever the owners say: they can't come to name
    // the operator through the store, so they are set by hand.
    sqlx::query(
        "UPDATE project_secret_owners SET owner = 'operator' WHERE project_id = $1 AND name = 'KEY'",
    )
    .bind(p.to_string())
    .execute(pg_test::operator_pool(&s))
    .await
    .unwrap();
    let put = ts.put_secret_in(SecretPlace::Project(p), "KEY", |_, _| b"v".to_vec(), None);
    refused(put.await, TENANT_CHANGED);
    assert_eq!(operator_rows(&s, p).await, 0);
}

/// The import decides for itself: the project may have become the
/// provider's after the caller looked.
#[tokio::test]
async fn a_tenants_import_refuses_a_managed_project() {
    let Some(s) = pg_test::store(NAME).await else {
        return;
    };
    let (_, ts, named) = setup(&s).await;
    let by_default = project(&ts, "Invoices").await;
    take(&ts, named, "KEY").await;
    ts.save_secret_owners(by_default, Some(Operator), &BTreeMap::new(), vec![], None)
        .await
        .unwrap();
    for p in [named, by_default] {
        let r = tenant_imports(&ts, p, "KEY").await;
        refused(r, "your provider manages this MCP server");
        assert!(ts.list_auth_configs(p).await.unwrap().is_empty());
        assert!(!ts.tenant_changed(p).await.unwrap());
    }
}

/// Projects a tenant may have imported into before 0030, as the audit log has
/// it, are marked; 0030 is run by a schema owner with no special rights.
#[tokio::test]
async fn migration_0030_marks_what_tenants_imported_into() {
    let Some((old, owner)) = pg_test::store_until(NAME, 29).await else {
        return;
    };
    let (a, b) = (
        pg_test::new_tenant(&old).await,
        pg_test::new_tenant(&old).await,
    );
    let (ats, bts) = (old.tenant(a), old.tenant(b));
    let mut ids = BTreeMap::new();
    for slug in ["crm", "crm-2", "billing", "shop", "shop-2", "ops"] {
        ids.insert(slug, project(&ats, slug).await);
    }
    let theirs = project(&bts, "crm").await;

    let mut c = PgConnection::connect(&owner).await.unwrap();
    let portal = "portal POST /portal/api/projects/{project}/import";
    for (action, target) in [
        (portal, "/portal/api/projects/crm/import"),
        (portal, "/t/acme/portal/api/projects/billing/import"),
        (portal, "/t/acme/portal/api/projects/shop-2/import"),
        // The operator's own imports don't count.
        (
            "POST /tenants/{tenant}/api/projects/{project_id}/import/bundle",
            "/tenants/acme/api/projects/ops/import/bundle",
        ),
        ("POST /tenants/{tenant}/projects", "/tenants/acme/projects"),
    ] {
        sqlx::query(
            "INSERT INTO admin_audit (id, at, actor, action, tenant_id, target, details) \
             VALUES ($1, now(), 'someone', $2, $3, $4, '{}')",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(action)
        .bind(a.0.to_string())
        .bind(target)
        .execute(&mut c)
        .await
        .unwrap();
    }
    // Row-level security is forced, so it binds a plain owner too.
    sqlx::raw_sql(
        "GRANT ALL ON SCHEMA public TO forge_app; \
         ALTER TABLE projects OWNER TO forge_app; \
         ALTER TABLE admin_audit OWNER TO forge_app; \
         SET ROLE forge_app;",
    )
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../migrations-pg/0030_tenant_changed.sql"
    ))
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::raw_sql("RESET ROLE").execute(&mut c).await.unwrap();

    let mut marked = Vec::new();
    for (slug, id) in &ids {
        if ats.tenant_changed(*id).await.unwrap() {
            marked.push(*slug);
        }
    }
    assert_eq!(marked, ["billing", "crm", "shop-2"]);
    assert!(!bts.tenant_changed(theirs).await.unwrap());
    // And row-level security is forced again.
    let forced: bool =
        sqlx::query_scalar("SELECT relforcerowsecurity FROM pg_class WHERE relname = 'projects'")
            .fetch_one(&mut c)
            .await
            .unwrap();
    assert!(forced);
}
