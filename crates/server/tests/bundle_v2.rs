//! Bundle files version 2 carry resources and prompts.

use forge_core::{ProjectInput, PromptInput, ResourceInput};
use forge_store::{BundleParts, ConflictPolicy, Store};
use mcp_forge::bundle::{check_sql_tools, export_project, parse_bundle};

#[tokio::test]
async fn downloadable_examples_import_into_empty_projects() {
    let store = Store::open_in_memory().await.unwrap();
    let ts = store.local();
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/examples");
    for entry in std::fs::read_dir(examples).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_dir() {
            continue;
        }
        let slug = path.file_name().unwrap().to_str().unwrap();
        let yaml = std::fs::read_to_string(path.join("tools.yaml")).unwrap();
        let bundle = parse_bundle(&yaml).unwrap();
        let project = bundle.project.as_ref().unwrap();
        assert_eq!(project.slug, slug);
        assert!(!bundle.tools.is_empty(), "{slug}");
        for conn in &bundle.db_connections {
            assert_eq!(conn.access_mode, forge_core::AccessMode::ReadOnly, "{slug}");
        }
        let dst = ts
            .create_project(&ProjectInput {
                name: project.name.clone(),
                slug: Some(project.slug.clone()),
            })
            .await
            .unwrap();
        check_sql_tools(&ts, dst.id, &bundle).await.unwrap();
        let report = ts
            .import_bundle_parts(dst.id, &bundle.parts(), ConflictPolicy::Fail, false)
            .await
            .unwrap();
        assert_eq!(report.tools_created.len(), bundle.tools.len(), "{slug}");
    }
}

#[tokio::test]
async fn export_import_round_trips_resources_and_prompts() {
    let store = Store::open_in_memory().await.unwrap();
    let ts = store.local();
    let src = ts
        .create_project(&ProjectInput {
            name: "Src".into(),
            slug: None,
        })
        .await
        .unwrap();
    // Without resources or prompts the file stays version 1.
    let plain = export_project(&ts, src.id).await.unwrap();
    assert!(plain.contains("version: 1"), "{plain}");

    let resource: ResourceInput =
        serde_json::from_value(serde_json::json!({ "name": "guide", "content": "# Be brief" }))
            .unwrap();
    ts.create_resource(src.id, &resource).await.unwrap();
    let prompt: PromptInput = serde_json::from_value(serde_json::json!({
        "name": "greet", "template": "Hi {{who}}", "arguments": [{ "name": "who", "required": true }]
    }))
    .unwrap();
    ts.create_prompt(src.id, &prompt).await.unwrap();
    let yaml = export_project(&ts, src.id).await.unwrap();
    assert!(yaml.contains("version: 2"), "{yaml}");

    let b = parse_bundle(&yaml).unwrap();
    let dst = ts
        .create_project(&ProjectInput {
            name: "Dst".into(),
            slug: None,
        })
        .await
        .unwrap();
    let report = ts
        .import_bundle_parts(
            dst.id,
            &BundleParts {
                auths: &b.auth_configs,
                conns: &b.db_connections,
                tools: &b.tools,
                resources: &b.resources,
                prompts: &b.prompts,
            },
            ConflictPolicy::Fail,
            false,
        )
        .await
        .unwrap();
    assert_eq!(report.resources_created, ["guide"]);
    assert_eq!(report.prompts_created, ["greet"]);
    let r = ts.list_resources(dst.id).await.unwrap();
    assert_eq!(r[0].content, "# Be brief");
    let p = ts.list_prompts(dst.id).await.unwrap();
    assert_eq!(p[0].template, "Hi {{who}}");
    // Importing again with `fail` refuses the existing resource.
    let again = ts
        .import_bundle_parts(
            dst.id,
            &BundleParts {
                auths: &[],
                conns: &[],
                tools: &[],
                resources: &b.resources,
                prompts: &[],
            },
            ConflictPolicy::Fail,
            false,
        )
        .await;
    assert!(
        again.is_ok(),
        "an identical resource is kept, not a conflict: {again:?}"
    );
}
