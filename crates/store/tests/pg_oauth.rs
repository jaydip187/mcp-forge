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
