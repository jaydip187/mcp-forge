//! The self-hosted `Workspace`: the request context project handlers take
//! instead of the local store.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::Request;
use forge_core::TenantId;
use forge_exec_http::MapSecretResolver;
use forge_store::Store;
use mcp_forge::login::CurrentUser;
use mcp_forge::workspace::{Actor, Mode, Workspace};
use mcp_forge::AppState;

#[tokio::test]
async fn workspace_self_hosted_matches_local() {
    let store = Store::open_in_memory().await.unwrap();
    let user = store.create_user("root", "unused-hash").await.unwrap();
    let state = AppState::new(store, Arc::new(MapSecretResolver::default()));

    // Signed in: the guard put the user on the request.
    let (mut parts, ()) = Request::builder()
        .method("GET")
        .uri("/projects")
        .body(())
        .unwrap()
        .into_parts();
    parts.extensions.insert(CurrentUser {
        user: user.clone(),
        token_hash: "h".into(),
    });
    let ws = Workspace::from_request_parts(&mut parts, &state)
        .await
        .unwrap_or_else(|_| panic!("workspace from a signed-in request"));
    assert_eq!(ws.store.tenant(), TenantId::LOCAL);
    assert_eq!(ws.mode, Mode::SelfHosted);
    assert!(ws.can_write, "admins may write");
    match &ws.actor {
        Actor::User(id, name) => {
            assert_eq!(*id, user.id);
            assert_eq!(name, "root");
        }
        _ => panic!("expected the signed-in user as actor"),
    }
    // Same tenant data as the local store.
    let p = state
        .store
        .local()
        .create_project(&forge_core::ProjectInput {
            name: "Demo".into(),
            slug: Some("demo".into()),
        })
        .await
        .unwrap();
    let seen = ws.store.list_projects().await.unwrap();
    assert_eq!(seen.iter().map(|p| p.id).collect::<Vec<_>>(), vec![p.id]);

    // Admin token or sign-in off: no user on the request.
    let (mut parts, ()) = Request::builder()
        .method("POST")
        .uri("/projects")
        .body(())
        .unwrap()
        .into_parts();
    let ws = Workspace::from_request_parts(&mut parts, &state)
        .await
        .unwrap_or_else(|_| panic!("workspace without a user"));
    assert_eq!(ws.store.tenant(), TenantId::LOCAL);
    assert!(matches!(ws.actor, Actor::Anonymous));
    assert!(ws.can_write);
}
