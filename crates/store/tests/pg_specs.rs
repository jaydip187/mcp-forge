//! Imported specs on the Postgres store: stored, read back and re-imported
//! inside the tenant's scope, and invisible to any other tenant.
#![cfg(feature = "pg")]

use forge_core::{ProjectInput, ToolInput};
use forge_store::{pg_test, NewSpec, StoreError};
use serde_json::json;
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn tool(name: &str, path: &str) -> ToolInput {
    serde_json::from_value(json!({
        "name": name,
        "description": "From the spec",
        "kind": {
            "type": "http", "method": "GET", "base_url": "https://api.example.com",
            "path_template": path,
        }
    }))
    .unwrap()
}

fn spec(title: &str) -> NewSpec {
    NewSpec {
        kind: "openapi3".into(),
        title: title.into(),
        version: "1".into(),
        source_url: Some("https://api.example.com/openapi.json".into()),
        filename: None,
        raw: format!(r#"{{"openapi":"3.0.0","info":{{"title":"{title}"}}}}"#),
        options: json!({ "base_url": "https://api.example.com" }),
    }
}

fn not_found<T: std::fmt::Debug>(r: Result<T, StoreError>) {
    assert!(matches!(r, Err(StoreError::NotFound(_))), "{r:?}");
}

#[tokio::test]
async fn pg_specs_round_trip() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let a = store.tenant(pg_test::new_tenant(&store).await);
    let b = store.tenant(pg_test::new_tenant(&store).await);
    let p = a
        .create_project(&ProjectInput {
            name: "CRM".into(),
            slug: None,
        })
        .await
        .unwrap();
    a.create_tool(p.id, &tool("manual", "/m")).await.unwrap();

    let tools = vec![
        (tool("list_users", "/users"), "listUsers".to_owned()),
        (tool("get_user", "/users/one"), "getUser".to_owned()),
    ];
    let (rec, created) = a.import_tools(p.id, &spec("Users"), &tools).await.unwrap();
    assert_eq!(created.len(), 2);
    assert_eq!(rec.title, "Users");

    let listed = a.list_specs(p.id).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, rec.id);
    let got = a.get_spec(p.id, rec.id).await.unwrap();
    assert_eq!(
        got.options,
        json!({ "base_url": "https://api.example.com" })
    );
    assert_eq!(got.source_url.as_deref(), rec.source_url.as_deref());
    assert!(a
        .get_spec_raw(p.id, rec.id)
        .await
        .unwrap()
        .contains("Users"));
    let mut from_spec: Vec<String> = a
        .tools_for_spec(p.id, rec.id)
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    from_spec.sort();
    assert_eq!(from_spec, ["get_user", "list_users"]);
    let mut names = a.tool_names(p.id).await.unwrap();
    names.sort();
    assert_eq!(names, ["get_user", "list_users", "manual"]);

    // A clashing name rolls the whole import back.
    let clash = vec![(tool("manual", "/x"), "x".to_owned())];
    assert!(a.import_tools(p.id, &spec("Clash"), &clash).await.is_err());
    assert_eq!(a.list_specs(p.id).await.unwrap().len(), 1);

    // Re-import: update one, delete one, add one.
    let get_user = created.iter().find(|t| t.name == "get_user").unwrap();
    let list_users = created.iter().find(|t| t.name == "list_users").unwrap();
    let manual = a.get_tool_by_name(p.id, "manual").await.unwrap();
    let (rec2, res) = a
        .apply_reimport(
            p.id,
            rec.id,
            &spec("Users v2"),
            &[(
                get_user.id,
                tool("get_user", "/v2/users/one"),
                "getUser".into(),
            )],
            &[(tool("delete_user", "/users/one"), "deleteUser".into())],
            // The manual tool isn't from this spec: not deleted.
            &[list_users.id, manual.id],
        )
        .await
        .unwrap();
    assert_eq!(rec2.title, "Users v2");
    assert!(rec2.updated_at.is_some());
    assert_eq!(res.deleted, vec![list_users.id]);
    assert_eq!(res.updated.len(), 1);
    assert_eq!(res.created.len(), 1);
    assert!(a
        .get_spec_raw(p.id, rec.id)
        .await
        .unwrap()
        .contains("Users v2"));
    let mut names = a.tool_names(p.id).await.unwrap();
    names.sort();
    assert_eq!(names, ["delete_user", "get_user", "manual"]);
    assert_eq!(a.tools_for_spec(p.id, rec.id).await.unwrap().len(), 2);

    // Tenant B sees none of it and can't change it.
    not_found(b.list_specs(p.id).await);
    not_found(b.get_spec(p.id, rec.id).await);
    not_found(b.get_spec_raw(p.id, rec.id).await);
    not_found(b.tools_for_spec(p.id, rec.id).await);
    assert!(b.tool_names(p.id).await.unwrap().is_empty());
    not_found(b.import_tools(p.id, &spec("Steal"), &[]).await);
    not_found(
        b.apply_reimport(p.id, rec.id, &spec("Steal"), &[], &[], &[get_user.id])
            .await,
    );
    not_found(b.get_spec(Uuid::new_v4(), rec.id).await);
    // A's spec is unchanged.
    assert_eq!(a.get_spec(p.id, rec.id).await.unwrap().title, "Users v2");
    assert_eq!(a.tools_for_spec(p.id, rec.id).await.unwrap().len(), 2);
}
