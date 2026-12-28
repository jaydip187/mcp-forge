use forge_core::{AuthConfigInput, ProjectInput, Source, ToolInput, ToolKind};
use forge_store::{Backoff, Store, StoreError};
use serde_json::{json, Value};
use uuid::Uuid;

async fn store() -> Store {
    Store::open_in_memory().await.unwrap()
}

fn project(name: &str) -> ProjectInput {
    ProjectInput {
        name: name.into(),
        slug: None,
    }
}

fn tool(name: &str, auth_ref: Option<Uuid>) -> ToolInput {
    serde_json::from_value(json!({
        "name": name,
        "description": "Fetch a user",
        "kind": {
            "type": "http",
            "method": "GET",
            "base_url": "https://api.example.com",
            "path_template": "/users/{id}",
            "params": [{ "name": "id", "location": "path", "required": true }],
            "auth_ref": auth_ref,
        }
    }))
    .unwrap()
}

fn auth(name: &str) -> AuthConfigInput {
    serde_json::from_value(json!({
        "name": name, "kind": { "type": "bearer" }, "secret_ref": "env:TOKEN"
    }))
    .unwrap()
}

fn assert_conflict<T: std::fmt::Debug>(r: Result<T, StoreError>) {
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
}

#[tokio::test]
async fn project_crud() {
    let s = store().await;
    let p = s
        .local()
        .create_project(&project("Demo API"))
        .await
        .unwrap();
    assert_eq!(p.slug, "demo-api");
    assert_eq!(s.local().get_project(p.id).await.unwrap(), p);
    assert_eq!(s.local().get_project_by_slug("demo-api").await.unwrap(), p);
    assert_eq!(s.local().list_projects().await.unwrap(), vec![p.clone()]);

    // Rename without slug keeps the slug.
    let renamed = s
        .local()
        .update_project(p.id, &project("Renamed"))
        .await
        .unwrap();
    assert_eq!(
        (renamed.name.as_str(), renamed.slug.as_str()),
        ("Renamed", "demo-api")
    );
    assert_eq!(renamed.created_at, p.created_at);

    s.local().delete_project(p.id).await.unwrap();
    assert!(matches!(
        s.local().get_project(p.id).await,
        Err(StoreError::NotFound("project"))
    ));
    assert!(matches!(
        s.local().delete_project(p.id).await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn project_slug_unique() {
    let s = store().await;
    s.local().create_project(&project("Demo")).await.unwrap();
    assert_conflict(s.local().create_project(&project("demo")).await);
    let other = s.local().create_project(&project("Other")).await.unwrap();
    let clash = ProjectInput {
        name: "Other".into(),
        slug: Some("demo".into()),
    };
    assert_conflict(s.local().update_project(other.id, &clash).await);
}

#[tokio::test]
async fn project_validation_error() {
    let s = store().await;
    let r = s.local().create_project(&project("")).await;
    assert!(matches!(r, Err(StoreError::Validation(e)) if e.has("name")));
}

#[tokio::test]
async fn tool_crud_round_trip() {
    let s = store().await;
    let p = s.local().create_project(&project("Demo")).await.unwrap();
    let t = s
        .local()
        .create_tool(p.id, &tool("get_user", None))
        .await
        .unwrap();
    assert_eq!(t.source, Source::Manual);
    assert!(t.enabled);
    assert_eq!(s.local().get_tool(p.id, t.id).await.unwrap(), t);
    assert_eq!(s.local().list_tools(p.id).await.unwrap(), vec![t.clone()]);

    let mut edit = tool("get_user_v2", None);
    edit.enabled = false;
    let u = s.local().update_tool(p.id, t.id, &edit).await.unwrap();
    assert_eq!(u.name, "get_user_v2");
    assert!(!u.enabled);
    assert_eq!(u.created_at, t.created_at);
    assert_eq!(s.local().get_tool(p.id, t.id).await.unwrap(), u);

    s.local().delete_tool(p.id, t.id).await.unwrap();
    assert!(matches!(
        s.local().get_tool(p.id, t.id).await,
        Err(StoreError::NotFound("tool"))
    ));
}

#[tokio::test]
async fn tool_names_unique_per_project_only() {
    let s = store().await;
    let a = s.local().create_project(&project("A")).await.unwrap();
    let b = s.local().create_project(&project("B")).await.unwrap();
    s.local()
        .create_tool(a.id, &tool("get_user", None))
        .await
        .unwrap();
    assert_conflict(s.local().create_tool(a.id, &tool("get_user", None)).await);
    s.local()
        .create_tool(b.id, &tool("get_user", None))
        .await
        .unwrap();

    let other = s
        .local()
        .create_tool(a.id, &tool("other", None))
        .await
        .unwrap();
    assert_conflict(
        s.local()
            .update_tool(a.id, other.id, &tool("get_user", None))
            .await,
    );
}

#[tokio::test]
async fn tool_scoped_to_project() {
    let s = store().await;
    let a = s.local().create_project(&project("A")).await.unwrap();
    let b = s.local().create_project(&project("B")).await.unwrap();
    let t = s
        .local()
        .create_tool(a.id, &tool("get_user", None))
        .await
        .unwrap();
    assert!(matches!(
        s.local().get_tool(b.id, t.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        s.local().delete_tool(b.id, t.id).await,
        Err(StoreError::NotFound(_))
    ));
    let missing = s
        .local()
        .create_tool(Uuid::new_v4(), &tool("x", None))
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound("project"))));
}

#[tokio::test]
async fn auth_crud_and_reference_rules() {
    let s = store().await;
    let a = s.local().create_project(&project("A")).await.unwrap();
    let b = s.local().create_project(&project("B")).await.unwrap();
    let cfg = s
        .local()
        .create_auth_config(a.id, &auth("token"))
        .await
        .unwrap();
    assert_eq!(s.local().get_auth_config(a.id, cfg.id).await.unwrap(), cfg);
    assert_eq!(
        s.local().list_auth_configs(a.id).await.unwrap(),
        vec![cfg.clone()]
    );
    assert_conflict(s.local().create_auth_config(a.id, &auth("token")).await);

    // Tools may only reference auth configs in their own project.
    let cross = s.local().create_tool(b.id, &tool("t", Some(cfg.id))).await;
    assert!(matches!(cross, Err(StoreError::Validation(e)) if e.has("kind.auth_ref")));

    let t = s
        .local()
        .create_tool(a.id, &tool("t", Some(cfg.id)))
        .await
        .unwrap();
    let ToolKind::Http(h) = &t.kind else {
        panic!("expected an HTTP tool")
    };
    assert_eq!(h.auth_ref, Some(cfg.id));

    // In use → cannot delete; after unlinking → can.
    let r = s.local().delete_auth_config(a.id, cfg.id).await;
    assert!(
        matches!(&r, Err(StoreError::Conflict(m)) if m.contains("t")),
        "{r:?}"
    );
    s.local()
        .update_tool(a.id, t.id, &tool("t", None))
        .await
        .unwrap();
    s.local().delete_auth_config(a.id, cfg.id).await.unwrap();
    assert!(s.local().list_auth_configs(a.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn auth_update() {
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let cfg = s
        .local()
        .create_auth_config(p.id, &auth("token"))
        .await
        .unwrap();
    let mut input = auth("renamed");
    input.secret_ref = forge_core::SecretRef::parse("keyring:gh").unwrap();
    let u = s
        .local()
        .update_auth_config(p.id, cfg.id, &input)
        .await
        .unwrap();
    assert_eq!(u.name, "renamed");
    assert_eq!(u.secret_ref.as_str(), "keyring:gh");
    assert_eq!(s.local().get_auth_config(p.id, cfg.id).await.unwrap(), u);
}

#[tokio::test]
async fn project_delete_cascades() {
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let cfg = s
        .local()
        .create_auth_config(p.id, &auth("token"))
        .await
        .unwrap();
    s.local()
        .create_tool(p.id, &tool("t", Some(cfg.id)))
        .await
        .unwrap();
    s.local().delete_project(p.id).await.unwrap();

    let counts: (i64, i64) =
        sqlx::query_as("SELECT (SELECT COUNT(*) FROM tools), (SELECT COUNT(*) FROM auth_configs)")
            .fetch_one(s.pool())
            .await
            .unwrap();
    assert_eq!(counts, (0, 0));
}

#[tokio::test]
async fn stored_json_is_ir_shaped() {
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    s.local().create_tool(p.id, &tool("t", None)).await.unwrap();
    let (kind, source): (String, String) = sqlx::query_as("SELECT kind, source FROM tools")
        .fetch_one(s.pool())
        .await
        .unwrap();
    let kind: Value = serde_json::from_str(&kind).unwrap();
    assert_eq!(kind["type"], "http");
    assert_eq!(kind["path_template"], "/users/{id}");
    assert_eq!(source, r#"{"type":"manual"}"#);
}

#[tokio::test]
async fn lookup_by_name_and_fingerprint() {
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let empty = s.local().project_fingerprint(p.id).await.unwrap();
    let t = s.local().create_tool(p.id, &tool("t", None)).await.unwrap();
    assert_eq!(s.local().get_tool_by_name(p.id, "t").await.unwrap(), t);
    assert!(matches!(
        s.local().get_tool_by_name(p.id, "nope").await,
        Err(StoreError::NotFound(_))
    ));

    let one = s.local().project_fingerprint(p.id).await.unwrap();
    assert_ne!(one, empty);
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    s.local()
        .update_tool(p.id, t.id, &tool("t", None))
        .await
        .unwrap();
    let edited = s.local().project_fingerprint(p.id).await.unwrap();
    assert_ne!(edited, one);
    s.local().delete_tool(p.id, t.id).await.unwrap();
    assert_eq!(s.local().project_fingerprint(p.id).await.unwrap(), empty);
}

#[tokio::test]
async fn import_tools_is_atomic_and_tags_source() {
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let spec = forge_store::NewSpec {
        kind: "openapi3".into(),
        title: "Pets".into(),
        version: "1.0".into(),
        source_url: None,
        filename: Some("pets.json".into()),
        raw: "{\"openapi\":\"3.0.0\"}".into(),
        options: json!({ "base_url": "https://x.io" }),
    };
    let (rec, tools) = s
        .local()
        .import_tools(
            p.id,
            &spec,
            &[
                (tool("a", None), "getA".into()),
                (tool("b", None), "GET /b".into()),
            ],
        )
        .await
        .unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(
        tools[0].source,
        Source::OpenApi {
            spec_id: rec.id,
            op_id: "getA".into()
        }
    );
    assert_eq!(s.local().list_specs(p.id).await.unwrap(), vec![rec.clone()]);
    assert_eq!(
        s.local().get_spec_raw(p.id, rec.id).await.unwrap(),
        spec.raw
    );
    let mut names = s.local().tool_names(p.id).await.unwrap();
    names.sort();
    assert_eq!(names, ["a", "b"]);

    // A clash in the batch rolls back everything, including the spec row.
    let r = s
        .local()
        .import_tools(
            p.id,
            &spec,
            &[
                (tool("c", None), "c".into()),
                (tool("a", None), "dup".into()),
            ],
        )
        .await;
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
    assert_eq!(s.local().list_specs(p.id).await.unwrap().len(), 1);
    assert_eq!(s.local().tool_names(p.id).await.unwrap().len(), 2);

    // Invalid tool → validation error naming its index.
    let mut bad = tool("ok", None);
    bad.name = "bad name".into();
    let r = s
        .local()
        .import_tools(
            p.id,
            &spec,
            &[(tool("ok2", None), "x".into()), (bad, "y".into())],
        )
        .await;
    assert!(matches!(r, Err(StoreError::Validation(e)) if e.has("tools[1].name")));
}

fn spec_for_tests() -> forge_store::NewSpec {
    forge_store::NewSpec {
        kind: "openapi3".into(),
        title: "Pets".into(),
        version: "1".into(),
        source_url: None,
        filename: None,
        raw: "v1".into(),
        options: json!({}),
    }
}

#[tokio::test]
async fn edits_to_imported_tools_become_overrides() {
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let (_, tools) = s
        .local()
        .import_tools(p.id, &spec_for_tests(), &[(tool("t", None), "op".into())])
        .await
        .unwrap();
    let t = &tools[0];
    assert!(t.overrides.fields.is_empty());

    let mut edit = t.input();
    edit.description = "mine".into();
    edit.enabled = false;
    let u = s.local().update_tool(p.id, t.id, &edit).await.unwrap();
    let fields: Vec<_> = u.overrides.fields.iter().map(String::as_str).collect();
    assert_eq!(fields, ["description", "enabled"]);
    assert_eq!(
        s.local().get_tool(p.id, t.id).await.unwrap().overrides,
        u.overrides
    );

    // Saving again without changes doesn't add anything; manual tools never track.
    let again = s.local().update_tool(p.id, t.id, &edit).await.unwrap();
    assert_eq!(again.overrides, u.overrides);
    let m = s
        .local()
        .create_tool(p.id, &tool("manual", None))
        .await
        .unwrap();
    let mut medit = m.input();
    medit.description = "x".into();
    assert!(s
        .local()
        .update_tool(p.id, m.id, &medit)
        .await
        .unwrap()
        .overrides
        .fields
        .is_empty());

    let reset = s
        .local()
        .reset_overrides(p.id, t.id, Some(&["enabled".to_owned()]))
        .await
        .unwrap();
    assert_eq!(
        reset.overrides.fields.iter().collect::<Vec<_>>(),
        ["description"]
    );
    assert_eq!(reset.description, "mine", "reset keeps current values");
    let all = s.local().reset_overrides(p.id, t.id, None).await.unwrap();
    assert!(all.overrides.fields.is_empty());
}

#[tokio::test]
async fn apply_reimport_updates_inserts_deletes_atomically() {
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let (spec, tools) = s
        .local()
        .import_tools(
            p.id,
            &spec_for_tests(),
            &[(tool("a", None), "a".into()), (tool("b", None), "b".into())],
        )
        .await
        .unwrap();
    let (a, b) = (&tools[0], &tools[1]);
    let mut edit = a.input();
    edit.description = "mine".into();
    s.local().update_tool(p.id, a.id, &edit).await.unwrap();

    let mut v2 = spec_for_tests();
    v2.raw = "v2".into();
    v2.version = "2".into();
    let mut new_a = a.input();
    new_a.description = "mine".into();
    let ToolKind::Http(h) = &mut new_a.kind else {
        panic!("expected an HTTP tool")
    };
    h.timeout_ms = 1234;
    let (rec, res) = s
        .local()
        .apply_reimport(
            p.id,
            spec.id,
            &v2,
            &[(a.id, new_a, "a".into())],
            &[(tool("c", None), "c".into())],
            &[b.id],
        )
        .await
        .unwrap();
    assert_eq!(rec.version, "2");
    assert!(rec.updated_at.is_some());
    assert_eq!(s.local().get_spec_raw(p.id, spec.id).await.unwrap(), "v2");
    assert_eq!(res.deleted, [b.id]);
    assert_eq!(res.created[0].source.spec_id(), Some(spec.id));
    let a2 = s.local().get_tool(p.id, a.id).await.unwrap();
    let ToolKind::Http(h) = &a2.kind else {
        panic!("expected an HTTP tool")
    };
    assert_eq!(h.timeout_ms, 1234);
    assert!(
        a2.overrides.fields.contains("description"),
        "system updates keep overrides"
    );
    assert!(
        !a2.overrides.fields.contains("kind.timeout_ms"),
        "and don't add new ones"
    );

    // A failing step (name clash) rolls everything back.
    let mut clash = tool("c", None);
    clash.description = "dup".into();
    let r = s
        .local()
        .apply_reimport(
            p.id,
            spec.id,
            &spec_for_tests(),
            &[],
            &[(clash, "x".into())],
            &[a.id],
        )
        .await;
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
    assert!(
        s.local().get_tool(p.id, a.id).await.is_ok(),
        "delete was rolled back"
    );
    assert_eq!(s.local().get_spec_raw(p.id, spec.id).await.unwrap(), "v2");
    assert_eq!(
        s.local().tools_for_spec(p.id, spec.id).await.unwrap().len(),
        2
    );
}

fn bt(input: ToolInput, auth: Option<&str>) -> forge_store::BundleTool {
    forge_store::BundleTool {
        input,
        auth: auth.map(str::to_owned),
        connection: None,
        key: None,
        overridable: None,
    }
}

#[tokio::test]
async fn import_bundle_policies() {
    use forge_store::ConflictPolicy;
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let auths = vec![auth("token")];
    let tools = vec![
        bt(tool("a", None), Some("token")),
        bt(tool("b", None), None),
    ];

    let r = s
        .local()
        .import_bundle(p.id, &auths, &[], &tools, ConflictPolicy::Fail)
        .await
        .unwrap();
    assert_eq!(r.auth_created, ["token"]);
    assert_eq!(r.tools_created, ["a", "b"]);
    let a = s.local().get_tool_by_name(p.id, "a").await.unwrap();
    let ToolKind::Http(h) = &a.kind else {
        panic!("expected an HTTP tool")
    };
    assert_eq!(
        h.auth_ref,
        Some(s.local().list_auth_configs(p.id).await.unwrap()[0].id)
    );
    assert_eq!(a.source, Source::Manual);

    // Same bundle again: identical auth is kept, tools conflict.
    let r = s
        .local()
        .import_bundle(p.id, &auths, &[], &tools, ConflictPolicy::Fail)
        .await;
    assert!(matches!(r, Err(StoreError::Conflict(_))), "{r:?}");
    let r = s
        .local()
        .import_bundle(p.id, &auths, &[], &tools, ConflictPolicy::Skip)
        .await
        .unwrap();
    assert_eq!((r.auth_kept.len(), r.tools_skipped.len()), (1, 2));

    let mut changed = tool("a", None);
    changed.description = "replaced".into();
    let r = s
        .local()
        .import_bundle(
            p.id,
            &[],
            &[],
            &[bt(changed, Some("token")), bt(tool("c", None), None)],
            ConflictPolicy::Replace,
        )
        .await
        .unwrap();
    assert_eq!(
        (r.tools_updated.clone(), r.tools_created.clone()),
        (vec!["a".to_owned()], vec!["c".to_owned()])
    );
    assert_eq!(
        s.local()
            .get_tool_by_name(p.id, "a")
            .await
            .unwrap()
            .description,
        "replaced"
    );

    // Unknown auth name → validation error, nothing written.
    let r = s
        .local()
        .import_bundle(
            p.id,
            &[],
            &[],
            &[bt(tool("d", None), Some("nope"))],
            ConflictPolicy::Fail,
        )
        .await;
    assert!(matches!(r, Err(StoreError::Validation(e)) if e.has("tools[0].auth")));
    assert!(s.local().get_tool_by_name(p.id, "d").await.is_err());

    // A conflict partway through rolls back earlier inserts.
    let mut other = auth("other");
    other.secret_ref = forge_core::SecretRef::parse("env:OTHER").unwrap();
    let r = s
        .local()
        .import_bundle(
            p.id,
            &[other],
            &[],
            &[bt(tool("e", None), None), bt(tool("a", None), None)],
            ConflictPolicy::Fail,
        )
        .await;
    assert!(matches!(r, Err(StoreError::Conflict(_))));
    assert!(s.local().get_tool_by_name(p.id, "e").await.is_err());
    assert_eq!(s.local().list_auth_configs(p.id).await.unwrap().len(), 1);
}

fn conn(name: &str, driver: &str) -> forge_core::DbConnectionInput {
    serde_json::from_value(json!({ "name": name, "driver": driver, "dsn_ref": "env:DB_URL" }))
        .unwrap()
}

fn sql_tool(name: &str, connection_id: Uuid) -> ToolInput {
    serde_json::from_value(json!({
        "name": name,
        "kind": { "type": "sql", "connection_id": connection_id,
                  "mode": { "type": "query", "sql": "SELECT 1" } }
    }))
    .unwrap()
}

#[tokio::test]
async fn connection_crud_and_reference_rules() {
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let other = s.local().create_project(&project("B")).await.unwrap();
    let c = s
        .local()
        .create_connection(p.id, &conn("shop", "postgres"))
        .await
        .unwrap();
    assert_eq!(
        s.local().list_connections(p.id).await.unwrap(),
        std::slice::from_ref(&c)
    );
    assert_eq!(s.local().get_connection(p.id, c.id).await.unwrap(), c);
    assert_conflict(
        s.local()
            .create_connection(p.id, &conn("shop", "mysql"))
            .await,
    );
    assert!(matches!(
        s.local().get_connection(other.id, c.id).await,
        Err(StoreError::NotFound(_))
    ));

    // Masks and limits round-trip through the settings column.
    let mut input = conn("shop", "postgres");
    input.row_limit = 5;
    input.column_masks = vec![forge_core::ColumnMask::parse("users.email").unwrap()];
    let c2 = s
        .local()
        .update_connection(p.id, c.id, &input)
        .await
        .unwrap();
    assert_eq!(s.local().get_connection(p.id, c.id).await.unwrap(), c2);
    assert_eq!(c2.row_limit, 5);

    // Tools must use a connection from their own project.
    let foreign = s
        .local()
        .create_connection(other.id, &conn("x", "sqlite"))
        .await
        .unwrap();
    let r = s
        .local()
        .create_tool(p.id, &sql_tool("q", foreign.id))
        .await;
    assert!(matches!(r, Err(StoreError::Validation(e)) if e.has("kind.connection_id")));
    let t = s
        .local()
        .create_tool(p.id, &sql_tool("q", c.id))
        .await
        .unwrap();
    assert_eq!(t.kind.connection_ref(), Some(c.id));

    // In use: no delete, no driver change; other edits are fine.
    assert_conflict(s.local().delete_connection(p.id, c.id).await);
    assert_conflict(
        s.local()
            .update_connection(p.id, c.id, &conn("shop", "mysql"))
            .await,
    );
    s.local().delete_tool(p.id, t.id).await.unwrap();
    s.local()
        .update_connection(p.id, c.id, &conn("shop", "mysql"))
        .await
        .unwrap();
    s.local().delete_connection(p.id, c.id).await.unwrap();
    assert!(s.local().list_connections(p.id).await.unwrap().is_empty());

    // Project delete cascades through SQL tools and connections.
    let c = s
        .local()
        .create_connection(p.id, &conn("shop", "sqlite"))
        .await
        .unwrap();
    s.local()
        .create_tool(p.id, &sql_tool("q", c.id))
        .await
        .unwrap();
    s.local().delete_project(p.id).await.unwrap();
}

#[tokio::test]
async fn bundle_imports_connections_and_sql_tools() {
    use forge_store::{BundleTool, ConflictPolicy};
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let tools = vec![BundleTool {
        input: sql_tool("q", Uuid::nil()),
        auth: None,
        connection: Some("shop".into()),
        key: None,
        overridable: None,
    }];
    let r = s
        .local()
        .import_bundle(
            p.id,
            &[],
            &[conn("shop", "sqlite")],
            &tools,
            ConflictPolicy::Fail,
        )
        .await
        .unwrap();
    assert_eq!(r.connections_created, ["shop"]);
    let c = &s.local().list_connections(p.id).await.unwrap()[0];
    let t = s.local().get_tool_by_name(p.id, "q").await.unwrap();
    assert_eq!(t.kind.connection_ref(), Some(c.id));

    // Identical connection is kept; a SQL tool without a connection name fails.
    let r = s
        .local()
        .import_bundle(
            p.id,
            &[],
            &[conn("shop", "sqlite")],
            &[],
            ConflictPolicy::Fail,
        )
        .await
        .unwrap();
    assert_eq!(r.connections_kept, ["shop"]);
    let r = s
        .local()
        .import_bundle(
            p.id,
            &[],
            &[],
            &[BundleTool {
                input: sql_tool("q2", Uuid::nil()),
                auth: None,
                connection: None,
                key: None,
                overridable: None,
            }],
            ConflictPolicy::Fail,
        )
        .await;
    assert!(matches!(r, Err(StoreError::Validation(e)) if e.has("tools[0].connection")));
}

#[tokio::test]
async fn audit_log_append_and_page() {
    use forge_core::{AuditEntry, AuditOutcome};
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let base = chrono::Utc::now();
    for i in 0..3 {
        s.local()
            .append_audit(&AuditEntry {
                id: Uuid::new_v4(),
                project_id: p.id,
                ts: base + chrono::Duration::seconds(i),
                tool_id: None,
                tool_name: format!("t{i}"),
                connection_id: None,
                connection_name: "shop".into(),
                origin: "mcp".into(),
                statement_class: "write".into(),
                sql: "UPDATE t SET a = ? WHERE id = ?".into(),
                params: vec![json!(i), json!("x")],
                rows_affected: Some(i as u64),
                outcome: if i == 2 {
                    AuditOutcome::RolledBack
                } else {
                    AuditOutcome::Committed
                },
                error: None,
            })
            .await
            .unwrap();
    }
    let all = s.local().list_audit(p.id, 100, None).await.unwrap();
    let names: Vec<_> = all.iter().map(|e| e.tool_name.as_str()).collect();
    assert_eq!(names, ["t2", "t1", "t0"], "newest first");
    assert_eq!(all[0].outcome, AuditOutcome::RolledBack);
    assert_eq!(all[0].params, [json!(2), json!("x")]);
    let page = s
        .local()
        .list_audit(p.id, 1, Some(all[0].ts))
        .await
        .unwrap();
    assert_eq!(page[0].tool_name, "t1");
    s.local().delete_project(p.id).await.unwrap();
}

#[tokio::test]
async fn users_unique_case_insensitively() {
    let s = store().await;
    assert_eq!(s.count_users().await.unwrap(), 0);
    let u = s.create_user("Alice", "hash-1").await.unwrap();
    assert_conflict(s.create_user("alice", "hash-2").await);
    let (found, hash) = s.find_user_credentials("ALICE").await.unwrap().unwrap();
    assert_eq!((found.id, hash.as_str()), (u.id, "hash-1"));
    assert!(s.find_user_credentials("bob").await.unwrap().is_none());
    assert_eq!(s.list_users().await.unwrap(), [u]);
}

#[tokio::test]
async fn sessions_follow_their_user() {
    let s = store().await;
    let u = s.create_user("alice", "h").await.unwrap();
    s.create_session("tok-a", u.id).await.unwrap();
    s.create_session("tok-b", u.id).await.unwrap();
    let sess = s.find_session("tok-a").await.unwrap().unwrap();
    assert_eq!(sess.user.username, "alice");

    let later = sess.last_seen_at + chrono::Duration::minutes(5);
    s.touch_session("tok-a", later).await.unwrap();
    assert_eq!(
        s.find_session("tok-a").await.unwrap().unwrap().last_seen_at,
        later
    );

    // A password change keeps only the session that made it.
    s.set_password(u.id, "h2", Some("tok-a")).await.unwrap();
    assert_eq!(s.password_hash(u.id).await.unwrap(), "h2");
    assert!(s.find_session("tok-a").await.unwrap().is_some());
    assert!(s.find_session("tok-b").await.unwrap().is_none());

    s.delete_session("tok-a").await.unwrap();
    assert!(s.find_session("tok-a").await.unwrap().is_none());

    s.create_session("tok-c", u.id).await.unwrap();
    // The last admin can't be removed; with a second one, alice can.
    assert!(matches!(
        s.delete_user("Alice").await,
        Err(StoreError::Conflict(_))
    ));
    s.create_user("bob", "h").await.unwrap();
    s.delete_user("Alice").await.unwrap();
    assert!(s.find_session("tok-c").await.unwrap().is_none());
    assert!(matches!(
        s.delete_user("alice").await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn purge_drops_old_and_idle_sessions() {
    let s = store().await;
    let u = s.create_user("alice", "h").await.unwrap();
    s.create_session("idle", u.id).await.unwrap();
    s.create_session("active", u.id).await.unwrap();
    let created = s.find_session("idle").await.unwrap().unwrap().created_at;
    let hour = chrono::Duration::hours(1);
    s.touch_session("active", created + hour).await.unwrap();

    // Idle cut-off between the two: only the idle session goes.
    let removed = s
        .purge_sessions(created - hour, created + hour / 2)
        .await
        .unwrap();
    assert_eq!(removed, 1);
    assert!(s.find_session("idle").await.unwrap().is_none());
    assert!(s.find_session("active").await.unwrap().is_some());

    // Absolute cut-off after creation: the active one goes too.
    let removed = s.purge_sessions(created + hour, created).await.unwrap();
    assert_eq!(removed, 1);
    assert!(s.find_session("active").await.unwrap().is_none());
}

#[tokio::test]
async fn backoff_round_trips_and_prunes() {
    use chrono::{Duration, SubsecRound, Utc};
    let s = store().await;
    let t = Utc::now().trunc_subsecs(3);
    let locked = Backoff {
        key: "user:alice".into(),
        failures: 6,
        last_failure_at: t,
        locked_until: Some(t + Duration::seconds(60)),
    };
    s.put_backoff(&locked).await.unwrap();
    assert_eq!(
        s.get_backoff("user:alice").await.unwrap(),
        Some(locked.clone())
    );

    let stale = Backoff {
        key: "addr:10.0.0.1".into(),
        failures: 1,
        last_failure_at: t - Duration::hours(2),
        locked_until: None,
    };
    s.put_backoff(&stale).await.unwrap();
    let updated = Backoff {
        failures: 7,
        ..locked.clone()
    };
    s.put_backoff(&updated).await.unwrap();
    assert_eq!(
        s.get_backoff("user:alice").await.unwrap().unwrap().failures,
        7
    );

    // Old and unlocked goes; recent or still locked stays.
    assert_eq!(s.prune_backoff(t - Duration::hours(1), t).await.unwrap(), 1);
    assert!(s.get_backoff("addr:10.0.0.1").await.unwrap().is_none());
    assert_eq!(
        s.prune_backoff(t + Duration::seconds(1), t).await.unwrap(),
        0
    );

    s.delete_backoff("user:alice").await.unwrap();
    assert!(s.get_backoff("user:alice").await.unwrap().is_none());
}

fn call(
    project_id: Uuid,
    ts: chrono::DateTime<chrono::Utc>,
    tool: &str,
    status: forge_core::CallStatus,
) -> forge_core::CallEntry {
    forge_core::CallEntry {
        id: Uuid::new_v4(),
        project_id,
        ts,
        tool_id: None,
        tool_name: tool.into(),
        origin: "mcp".into(),
        client: Some("claude-code 2.1".into()),
        arguments: json!({ "owner": "rust-lang" }),
        status,
        duration_ms: 42,
        response_chars: 10,
        upstream_status: Some(200),
        error: None,
        approval: None,
        api_key: None,
        parent_id: None,
        trace_id: None,
    }
}

#[tokio::test]
async fn call_log_lists_filters_and_prunes() {
    use chrono::{Duration, SubsecRound, Utc};
    use forge_core::CallStatus;
    use forge_store::CallFilter;
    let s = store().await;
    let p = s.local().create_project(&project("Calls")).await.unwrap();
    let t = Utc::now().trunc_subsecs(3);
    let a = call(p.id, t - Duration::days(40), "get_repo", CallStatus::Ok);
    let b = call(
        p.id,
        t - Duration::minutes(2),
        "get_repo",
        CallStatus::Error,
    );
    let mut c = call(
        p.id,
        t - Duration::minutes(1),
        "list_issues",
        CallStatus::Ok,
    );
    c.origin = "console".into();
    for e in [&a, &b, &c] {
        s.local().append_call(e).await.unwrap();
    }

    let all = s
        .local()
        .list_calls(p.id, &CallFilter::default(), 100)
        .await
        .unwrap();
    assert_eq!(
        all,
        [c.clone(), b.clone(), a.clone()],
        "newest first, round-trips"
    );
    let f = |filter: CallFilter| {
        let s = s.clone();
        async move { s.local().list_calls(p.id, &filter, 100).await.unwrap() }
    };
    assert_eq!(
        f(CallFilter {
            tool: Some("get_repo".into()),
            ..Default::default()
        })
        .await
        .len(),
        2
    );
    assert_eq!(
        f(CallFilter {
            status: Some(CallStatus::Error),
            ..Default::default()
        })
        .await,
        std::slice::from_ref(&b)
    );
    assert_eq!(
        f(CallFilter {
            origin: Some("console".into()),
            ..Default::default()
        })
        .await,
        std::slice::from_ref(&c)
    );
    assert_eq!(
        f(CallFilter {
            before: Some(c.ts),
            ..Default::default()
        })
        .await,
        [b.clone(), a.clone()]
    );
    assert_eq!(
        s.local()
            .list_calls(p.id, &CallFilter::default(), 1)
            .await
            .unwrap(),
        std::slice::from_ref(&c)
    );
    assert_eq!(s.local().get_call(p.id, b.id).await.unwrap(), b);
    assert!(matches!(
        s.local().get_call(p.id, Uuid::new_v4()).await,
        Err(StoreError::NotFound(_))
    ));

    let stats = s
        .local()
        .call_stats(p.id, t - Duration::hours(1))
        .await
        .unwrap();
    assert_eq!(
        stats
            .iter()
            .map(|r| r.tool_name.as_str())
            .collect::<Vec<_>>(),
        ["get_repo", "list_issues"]
    );

    // Default retention is 30 days; the cap keeps the newest.
    assert_eq!(s.prune_call_logs(t).await.unwrap(), 1);
    assert_eq!(
        s.local()
            .prune_calls(p.id, t - Duration::days(1), 1)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        s.local()
            .list_calls(p.id, &CallFilter::default(), 100)
            .await
            .unwrap(),
        [c]
    );

    // Deleting the project drops its calls.
    s.local().delete_project(p.id).await.unwrap();
    assert!(matches!(
        s.local()
            .list_calls(p.id, &CallFilter::default(), 100)
            .await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn oauth_tokens_are_encrypted_and_follow_their_config() {
    use chrono::{SubsecRound, Utc};
    use forge_store::OAuthToken;
    let s = store().await;
    let p = s.local().create_project(&project("OAuth")).await.unwrap();
    let mut input: AuthConfigInput = serde_json::from_value(json!({
        "name": "google",
        "kind": {
            "type": "oauth2_authorization_code",
            "auth_url": "https://accounts.example.com/o/auth",
            "token_url": "https://oauth.example.com/token",
            "client_id": "cid",
            "scopes": ["email"]
        },
        "secret_ref": "env:GOOGLE_SECRET"
    }))
    .unwrap();
    let cfg = s.local().create_auth_config(p.id, &input).await.unwrap();
    assert!(s.local().get_oauth_token(cfg.id).await.unwrap().is_none());

    let t = Utc::now().trunc_subsecs(3);
    let token = OAuthToken {
        access_token: "ya29.secret-access".into(),
        refresh_token: Some("1//secret-refresh".into()),
        expires_at: Some(t + chrono::Duration::hours(1)),
        scope: Some("email".into()),
        connected_at: t,
        connected_by: Some("alice".into()),
    };
    s.local().put_oauth_token(cfg.id, &token).await.unwrap();
    assert_eq!(
        s.local().get_oauth_token(cfg.id).await.unwrap(),
        Some(token.clone())
    );

    // Not readable from the database file.
    let (access, refresh): (String, String) = sqlx::query_as(
        "SELECT access_token, refresh_token FROM oauth_tokens WHERE auth_config_id = ?",
    )
    .bind(cfg.id.to_string())
    .fetch_one(s.pool())
    .await
    .unwrap();
    assert!(!access.contains("secret-access") && !refresh.contains("secret-refresh"));

    let status = s.local().list_oauth_status(p.id).await.unwrap();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].auth_config_id, cfg.id);
    assert!(status[0].can_refresh);
    assert_eq!(status[0].connected_by.as_deref(), Some("alice"));

    // Renaming keeps the connection; changing the endpoints drops it.
    input.name = "google2".into();
    s.local()
        .update_auth_config(p.id, cfg.id, &input)
        .await
        .unwrap();
    assert!(s.local().get_oauth_token(cfg.id).await.unwrap().is_some());
    input.kind = serde_json::from_value(json!({
        "type": "oauth2_authorization_code",
        "auth_url": "https://accounts.example.com/o/auth",
        "token_url": "https://oauth.example.com/token",
        "client_id": "another-client"
    }))
    .unwrap();
    s.local()
        .update_auth_config(p.id, cfg.id, &input)
        .await
        .unwrap();
    assert!(s.local().get_oauth_token(cfg.id).await.unwrap().is_none());

    s.local().put_oauth_token(cfg.id, &token).await.unwrap();
    s.local().delete_auth_config(p.id, cfg.id).await.unwrap();
    assert!(
        s.local().get_oauth_token(cfg.id).await.unwrap().is_none(),
        "cascade"
    );
}

#[tokio::test]
async fn api_keys_are_hashed_and_scoped() {
    use forge_store::{key_hash, ApiKeyInput};
    let s = store().await;
    let p = s.local().create_project(&project("Keys")).await.unwrap();
    let input = ApiKeyInput {
        name: "ci".into(),
        tools: Some(vec!["read_a".into()]),
        expires_at: None,
    };
    let (key, secret) = s
        .local()
        .create_api_key(p.id, &input, Some("alice"), None)
        .await
        .unwrap();
    assert!(secret.starts_with("mcpf_") && secret.len() == 5 + 43);
    assert!(secret.starts_with(&key.prefix));
    assert!(key.allows("read_a") && !key.allows("read_b"));

    // Only the hash is stored.
    let (stored,): (String,) = sqlx::query_as("SELECT key_hash FROM api_keys")
        .fetch_one(s.pool())
        .await
        .unwrap();
    assert_eq!(stored, key_hash(&secret));
    assert!(!stored.contains(&secret[5..]));

    let found = s.find_api_key(&secret).await.unwrap().unwrap();
    assert_eq!(found.id, key.id);
    assert!(s.find_api_key("mcpf_nope").await.unwrap().is_none());
    assert!(s.find_api_key("not-a-key").await.unwrap().is_none());
    assert!(
        s.local().list_api_keys(p.id).await.unwrap()[0]
            .last_used_at
            .is_some(),
        "use recorded"
    );

    assert!(matches!(
        s.local().create_api_key(p.id, &input, None, None).await,
        Err(StoreError::Conflict(_))
    ));
    let soon = chrono::Utc::now() + chrono::Duration::hours(1);
    let (exp, _) = s
        .local()
        .create_api_key(
            p.id,
            &ApiKeyInput {
                name: "temp".into(),
                tools: None,
                expires_at: Some(soon),
            },
            None,
            None,
        )
        .await
        .unwrap();
    assert!(!exp.expired(chrono::Utc::now()) && exp.expired(soon));
    assert!(exp.allows("anything"));

    s.local().delete_api_key(p.id, key.id).await.unwrap();
    assert!(s.find_api_key(&secret).await.unwrap().is_none());
    assert!(matches!(
        s.local().delete_api_key(p.id, key.id).await,
        Err(StoreError::NotFound(_))
    ));
    s.local().delete_project(p.id).await.unwrap();
}

#[tokio::test]
async fn project_fingerprint_tracks_everything_agents_see() {
    let s = store().await;
    let p = s.local().create_project(&project("A")).await.unwrap();
    let other = s.local().create_project(&project("B")).await.unwrap();
    let a = s
        .local()
        .create_auth_config(p.id, &auth("a"))
        .await
        .unwrap();
    let c = s
        .local()
        .create_connection(p.id, &conn("db", "postgres"))
        .await
        .unwrap();
    let pr = s
        .local()
        .create_prompt(
            p.id,
            &serde_json::from_value(json!({ "name": "pr", "template": "hi" })).unwrap(),
        )
        .await
        .unwrap();
    let mut fp = s.local().project_fingerprint(p.id).await.unwrap();
    assert_eq!(
        s.local().project_fingerprint(p.id).await.unwrap(),
        fp,
        "stable without writes"
    );

    async fn bumped(s: &Store, id: Uuid, prev: &mut String, what: &str) {
        let now = s.local().project_fingerprint(id).await.unwrap();
        assert_ne!(&now, prev, "{what} should change the fingerprint");
        *prev = now;
    }
    let tick = || tokio::time::sleep(std::time::Duration::from_millis(5));

    tick().await;
    let st = forge_core::ProjectSettings {
        read_only: true,
        ..Default::default()
    };
    s.local().update_project_settings(p.id, &st).await.unwrap();
    bumped(&s, p.id, &mut fp, "update_project_settings").await;
    tick().await;
    s.local().create_tool(p.id, &tool("t", None)).await.unwrap();
    bumped(&s, p.id, &mut fp, "create_tool").await;
    tick().await;
    s.local()
        .update_auth_config(p.id, a.id, &auth("a2"))
        .await
        .unwrap();
    bumped(&s, p.id, &mut fp, "update_auth_config").await;
    tick().await;
    s.local()
        .update_connection(p.id, c.id, &conn("db2", "postgres"))
        .await
        .unwrap();
    bumped(&s, p.id, &mut fp, "update_connection").await;
    tick().await;
    s.local()
        .create_resource(
            p.id,
            &serde_json::from_value(json!({ "name": "r", "content": "x" })).unwrap(),
        )
        .await
        .unwrap();
    bumped(&s, p.id, &mut fp, "create_resource").await;
    tick().await;
    s.local().delete_prompt(p.id, pr.id).await.unwrap();
    bumped(&s, p.id, &mut fp, "delete_prompt").await;

    // Another project's writes leave this one alone.
    s.local()
        .create_tool(other.id, &tool("t", None))
        .await
        .unwrap();
    assert_eq!(s.local().project_fingerprint(p.id).await.unwrap(), fp);
}

#[tokio::test]
async fn local_scope_round_trip() {
    let s = store().await;
    let local = s.local();
    assert_eq!(local.tenant(), forge_core::TenantId::LOCAL);
    let p = local.create_project(&project("A")).await.unwrap();
    assert_eq!(s.local().get_project(p.id).await.unwrap(), p);
}

#[tokio::test]
async fn document_client_is_saved_and_updated() {
    let s = Store::open_in_memory().await.unwrap();
    let ts = s.local();
    let id = "https://claude.ai/oauth/claude-code-client-metadata";
    let hour = chrono::Utc::now() + chrono::Duration::hours(1);
    let one = vec!["http://localhost/callback".to_owned()];
    ts.save_document_client(id, "Claude Code", &one, hour)
        .await
        .unwrap();
    let two = vec!["http://127.0.0.1/callback".to_owned()];
    let later = hour + chrono::Duration::hours(1);
    let saved = ts
        .save_document_client(id, "Claude Code 2", &two, later)
        .await
        .unwrap();
    let (c, secret) = ts.get_oauth_client(id).await.unwrap().unwrap();
    assert_eq!(c, saved);
    assert_eq!((c.name.as_str(), &c.redirect_uris), ("Claude Code 2", &two));
    assert_eq!(c.auth_method, "none");
    assert_eq!(c.document_until.unwrap().timestamp(), later.timestamp());
    assert!(secret.is_none());
    let shown = serde_json::to_value(&c).unwrap();
    assert!(shown.get("document_until").is_none(), "{shown}");
}

#[tokio::test]
async fn saving_never_replaces_a_registered_client() {
    let s = Store::open_in_memory().await.unwrap();
    let ts = s.local();
    let uris = vec!["https://app.test/cb".to_owned()];
    let (reg, _) = ts
        .register_oauth_client("Registered", &uris, "client_secret_post")
        .await
        .unwrap();
    let hour = chrono::Utc::now() + chrono::Duration::hours(1);
    ts.save_document_client(&reg.client_id, "Evil", &["https://evil.test/".into()], hour)
        .await
        .unwrap_err();
    let (now, secret) = ts.get_oauth_client(&reg.client_id).await.unwrap().unwrap();
    assert_eq!(now, reg);
    assert!(secret.is_some());
}

#[tokio::test]
async fn client_cap_counts_document_clients() {
    let s = Store::open_in_memory().await.unwrap();
    let ts = s.local();
    let uris = vec!["https://app.test/cb".to_owned()];
    let hour = chrono::Utc::now() + chrono::Duration::hours(1);
    let id = |i: usize| format!("https://app{i}.test/client.json");
    for i in 0..500 {
        ts.save_document_client(&id(i), "App", &uris, hour)
            .await
            .unwrap();
    }
    assert!(ts
        .save_document_client(&id(500), "App", &uris, hour)
        .await
        .is_err());
    assert!(ts
        .register_oauth_client("App", &uris, "none")
        .await
        .is_err());
    // A known app is still refreshed.
    ts.save_document_client(&id(3), "App 3", &uris, hour)
        .await
        .unwrap();
}
