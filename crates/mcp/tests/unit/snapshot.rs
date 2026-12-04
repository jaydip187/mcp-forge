use super::*;
use forge_core::{ProjectInput, ToolInput};
use serde_json::json;

async fn project() -> (TenantStore, Uuid) {
    let store = forge_store::Store::open_in_memory().await.unwrap().local();
    let p = store
        .create_project(&ProjectInput {
            name: "Shop".into(),
            slug: None,
        })
        .await
        .unwrap();
    (store, p.id)
}

fn tool(name: &str) -> ToolInput {
    serde_json::from_value(json!({
        "name": name, "description": "d",
        "kind": { "type": "http", "method": "GET", "base_url": "https://x.io", "path_template": "/a" }
    }))
    .unwrap()
}

#[tokio::test]
async fn repeated_gets_share_one_snapshot() {
    let (store, pid) = project().await;
    let snaps = Snapshots::default();
    let a = snaps.get(&store, pid).await.unwrap();
    let b = snaps.get(&store, pid).await.unwrap();
    assert!(Arc::ptr_eq(&a, &b));
}

#[tokio::test]
async fn invalidate_picks_up_new_tools() {
    let (store, pid) = project().await;
    let snaps = Snapshots::default();
    let a = snaps.get(&store, pid).await.unwrap();
    assert!(a.tools.is_empty());
    store.create_tool(pid, &tool("list_users")).await.unwrap();
    // Cached until told (or until the recheck interval passes).
    assert!(Arc::ptr_eq(&a, &snaps.get(&store, pid).await.unwrap()));
    snaps.invalidate(pid);
    let b = snaps.get(&store, pid).await.unwrap();
    assert!(!Arc::ptr_eq(&a, &b));
    assert_eq!(b.tools.len(), 1);
    assert!(b.by_name.contains_key("list_users"));
}

#[tokio::test]
async fn fingerprint_catches_out_of_process_settings_change() {
    let (store, pid) = project().await;
    let snaps = Snapshots::with_recheck(Duration::ZERO);
    let a = snaps.get(&store, pid).await.unwrap();
    assert!(!a.settings.read_only);
    // Unchanged fingerprint: the snapshot is reused even though it was rechecked.
    assert!(Arc::ptr_eq(&a, &snaps.get(&store, pid).await.unwrap()));
    tokio::time::sleep(Duration::from_millis(5)).await;
    let mut st = a.settings.clone();
    st.read_only = true;
    store.update_project_settings(pid, &st).await.unwrap();
    let b = snaps.get(&store, pid).await.unwrap();
    assert!(b.settings.read_only);
}

#[tokio::test]
async fn unknown_project_is_not_found() {
    let (store, _) = project().await;
    let snaps = Snapshots::default();
    assert!(matches!(
        snaps.get(&store, Uuid::new_v4()).await,
        Err(StoreError::NotFound(_))
    ));
}
