//! MCP OAuth clients and grants are tenant data on Postgres.
#![cfg(feature = "pg")]

use chrono::Duration;
use forge_core::ProjectInput;
use forge_store::{pg_test, Store};
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

async fn project(store: &Store, t: forge_core::TenantId) -> Uuid {
    store
        .tenant(t)
        .create_project(&ProjectInput {
            name: format!("P{}", &Uuid::new_v4().simple().to_string()[..8]),
            slug: None,
        })
        .await
        .unwrap()
        .id
}

fn uris() -> Vec<String> {
    vec!["https://app.test/cb".into()]
}

#[tokio::test]
async fn tokens_work_only_in_their_tenant() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let (a, b) = (
        pg_test::new_tenant(&store).await,
        pg_test::new_tenant(&store).await,
    );
    let (ta, tb) = (store.tenant(a), store.tenant(b));
    let p = project(&store, a).await;
    let (client, _) = ta
        .register_oauth_client("App", &uris(), "none")
        .await
        .unwrap();
    assert!(tb
        .get_oauth_client(&client.client_id)
        .await
        .unwrap()
        .is_none());
    assert!(ta
        .get_oauth_client(&client.client_id)
        .await
        .unwrap()
        .is_some());

    let who = store
        .operator()
        .upsert_identity("https://idp.test", "alice", None, None)
        .await
        .unwrap();
    let t = ta
        .create_oauth_grant(
            &client.client_id,
            p,
            Some("alice"),
            Some(who.id),
            Duration::hours(1),
            Duration::days(30),
        )
        .await
        .unwrap();
    assert_eq!(t.grant.subject, Some(who.id));
    assert!(tb
        .find_oauth_access(&t.access_token)
        .await
        .unwrap()
        .is_none());
    let g = ta
        .find_oauth_access(&t.access_token)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((g.project_id, g.subject), (p, Some(who.id)));
    // B can't revoke, list or refresh A's grant.
    assert!(!tb.revoke_oauth_token(&t.access_token).await.unwrap());
    assert!(tb.list_tenant_grants().await.unwrap().is_empty());
    assert!(tb
        .refresh_oauth_grant(
            &t.refresh_token,
            &client.client_id,
            Duration::hours(1),
            Duration::days(1)
        )
        .await
        .unwrap()
        .is_none());
    assert_eq!(ta.list_tenant_grants().await.unwrap().len(), 1);
}

#[tokio::test]
async fn refresh_rotates_within_tenant() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let a = pg_test::new_tenant(&store).await;
    let ta = store.tenant(a);
    let p = project(&store, a).await;
    let (client, _) = ta
        .register_oauth_client("App", &uris(), "none")
        .await
        .unwrap();
    let t = ta
        .create_oauth_grant(
            &client.client_id,
            p,
            None,
            None,
            Duration::hours(1),
            Duration::days(30),
        )
        .await
        .unwrap();
    let r = ta
        .refresh_oauth_grant(
            &t.refresh_token,
            &client.client_id,
            Duration::hours(1),
            Duration::days(30),
        )
        .await
        .unwrap()
        .unwrap();
    assert_ne!(r.access_token, t.access_token);
    assert!(ta
        .find_oauth_access(&t.access_token)
        .await
        .unwrap()
        .is_none());
    assert!(ta
        .find_oauth_access(&r.access_token)
        .await
        .unwrap()
        .is_some());
    // The old refresh token is spent.
    assert!(ta
        .refresh_oauth_grant(
            &t.refresh_token,
            &client.client_id,
            Duration::hours(1),
            Duration::days(30)
        )
        .await
        .unwrap()
        .is_none());
    let g = ta.delete_tenant_grant(r.grant.id).await.unwrap();
    assert_eq!(g.id, r.grant.id);
    assert!(ta
        .find_oauth_access(&r.access_token)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn grantless_clients_expire() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let a = pg_test::new_tenant(&store).await;
    let ta = store.tenant(a);
    let p = project(&store, a).await;
    let (idle, _) = ta
        .register_oauth_client("Idle", &uris(), "none")
        .await
        .unwrap();
    let (used, _) = ta
        .register_oauth_client("Used", &uris(), "none")
        .await
        .unwrap();
    ta.create_oauth_grant(
        &used.client_id,
        p,
        None,
        None,
        Duration::hours(1),
        Duration::days(30),
    )
    .await
    .unwrap();
    // Connected once, then disconnected: it may reconnect with its id.
    let (revoked, _) = ta
        .register_oauth_client("Revoked", &uris(), "none")
        .await
        .unwrap();
    let g = ta
        .create_oauth_grant(
            &revoked.client_id,
            p,
            None,
            None,
            Duration::hours(1),
            Duration::days(30),
        )
        .await
        .unwrap();
    ta.delete_tenant_grant(g.grant.id).await.unwrap();
    sqlx::query("UPDATE oauth_clients SET created_at = now() - interval '25 hours' WHERE client_id = ANY($1)")
        .bind(vec![
            idle.client_id.clone(),
            used.client_id.clone(),
            revoked.client_id.clone(),
        ])
        .execute(pg_test::operator_pool(&store))
        .await
        .unwrap();
    ta.register_oauth_client("New", &uris(), "none")
        .await
        .unwrap();
    assert!(ta
        .get_oauth_client(&idle.client_id)
        .await
        .unwrap()
        .is_none());
    assert!(ta
        .get_oauth_client(&used.client_id)
        .await
        .unwrap()
        .is_some());
    assert!(ta
        .get_oauth_client(&revoked.client_id)
        .await
        .unwrap()
        .is_some());
}

// ---- apps known by a client ID document ------------------------------------------

const DOC: &str = "https://claude.ai/oauth/mcp-oauth-client-metadata";

fn hour() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now() + Duration::hours(1)
}

#[tokio::test]
async fn same_document_in_two_tenants() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let mut kept = Vec::new();
    for _ in 0..2 {
        let t = pg_test::new_tenant(&store).await;
        let p = project(&store, t).await;
        let ts = store.tenant(t);
        ts.save_document_client(DOC, "Claude", &uris(), hour())
            .await
            .unwrap();
        let g = ts
            .create_oauth_grant(DOC, p, None, None, Duration::hours(1), Duration::days(30))
            .await
            .unwrap();
        kept.push((t, g));
    }
    let (ta, tb) = (store.tenant(kept[0].0), store.tenant(kept[1].0));
    ta.save_document_client(DOC, "Renamed", &uris(), hour())
        .await
        .unwrap();
    let name = |c: Option<(forge_store::OAuthClient, Option<String>)>| c.unwrap().0.name;
    assert_eq!(name(ta.get_oauth_client(DOC).await.unwrap()), "Renamed");
    assert_eq!(name(tb.get_oauth_client(DOC).await.unwrap()), "Claude");
    assert_eq!(ta.list_tenant_grants().await.unwrap().len(), 1);

    // Withdrawn in one tenant: its connection stays, the other keeps its copy.
    ta.withdraw_document_client(DOC).await.unwrap();
    let addresses =
        |c: Option<(forge_store::OAuthClient, Option<String>)>| c.unwrap().0.redirect_uris.len();
    assert_eq!(addresses(ta.get_oauth_client(DOC).await.unwrap()), 0);
    assert_eq!(addresses(tb.get_oauth_client(DOC).await.unwrap()), 1);
    assert!(ta
        .find_oauth_access(&kept[0].1.access_token)
        .await
        .unwrap()
        .is_some());

    // The first tenant's copy goes, with its connection; the other stays.
    sqlx::query("DELETE FROM oauth_clients WHERE tenant_id = $1 AND client_id = $2")
        .bind(kept[0].0 .0.to_string())
        .bind(DOC)
        .execute(pg_test::operator_pool(&store))
        .await
        .unwrap();
    assert!(ta
        .find_oauth_access(&kept[0].1.access_token)
        .await
        .unwrap()
        .is_none());
    assert!(tb
        .find_oauth_access(&kept[1].1.access_token)
        .await
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn idle_document_clients_are_removed_after_a_day() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = pg_test::new_tenant(&store).await;
    let p = project(&store, t).await;
    let ts = store.tenant(t);
    let used = "https://used.test/app.json";
    let idle = "https://idle.test/app.json";
    for id in [used, idle] {
        ts.save_document_client(id, "App", &uris(), hour())
            .await
            .unwrap();
    }
    ts.create_oauth_grant(used, p, None, None, Duration::hours(1), Duration::days(30))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE oauth_clients SET created_at = now() - interval '25 hours' WHERE tenant_id = $1",
    )
    .bind(t.0.to_string())
    .execute(pg_test::operator_pool(&store))
    .await
    .unwrap();
    ts.save_document_client(DOC, "Claude", &uris(), hour())
        .await
        .unwrap();
    assert!(ts.get_oauth_client(idle).await.unwrap().is_none());
    assert!(ts.get_oauth_client(used).await.unwrap().is_some());
}

/// Connections made before 0028 keep working after it, when it is run by a
/// schema owner with no special rights.
#[tokio::test]
async fn migration_0028_keeps_existing_connections() {
    use sqlx::Connection;
    let Some((old, owner)) = pg_test::store_until(NAME, 27).await else {
        return;
    };
    let t = pg_test::new_tenant(&old).await;
    let p = project(&old, t).await;
    let ts = old.tenant(t);
    let mut c = sqlx::PgConnection::connect(&owner).await.unwrap();
    sqlx::query(
        "INSERT INTO oauth_clients (tenant_id, client_id, name, redirect_uris, auth_method, created_at) \
         VALUES ($1, 'mcpc_old', 'Old', '[\"https://app.test/cb\"]', 'none', now())",
    )
    .bind(t.0.to_string())
    .execute(&mut c)
    .await
    .unwrap();
    let g = ts
        .create_oauth_grant(
            "mcpc_old",
            p,
            None,
            None,
            Duration::hours(1),
            Duration::days(30),
        )
        .await
        .unwrap();
    sqlx::raw_sql(
        "GRANT ALL ON SCHEMA public TO forge_app; \
         ALTER TABLE oauth_clients OWNER TO forge_app; \
         ALTER TABLE oauth_grants OWNER TO forge_app; \
         SET ROLE forge_app;",
    )
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../migrations-pg/0028_client_id_documents.sql"
    ))
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::raw_sql("RESET ROLE").execute(&mut c).await.unwrap();
    assert!(ts
        .find_oauth_access(&g.access_token)
        .await
        .unwrap()
        .is_some());
    let (old_client, _) = ts.get_oauth_client("mcpc_old").await.unwrap().unwrap();
    assert!(old_client.document_until.is_none());
    ts.save_document_client(DOC, "Claude", &uris(), hour())
        .await
        .unwrap();
}
