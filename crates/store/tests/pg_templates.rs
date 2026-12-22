//! Templates, versions and tenant instances on Postgres.
#![cfg(feature = "pg")]

use forge_core::{ProjectInput, Rollout, TenantStatus, VersionStatus};
use forge_store::{pg_test, NewTemplate, Store, StoreError};
use serde_json::json;
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

async fn template(store: &Store, rollout: Rollout) -> forge_core::Template {
    let slug = format!("tpl{}", &Uuid::new_v4().simple().to_string()[..10]);
    store
        .operator()
        .create_template(&NewTemplate {
            slug,
            name: "CRM".into(),
            description: None,
            rollout,
            stage: None,
        })
        .await
        .unwrap()
}

async fn project(store: &Store, tenant: forge_core::TenantId) -> Uuid {
    store
        .tenant(tenant)
        .create_project(&ProjectInput {
            name: "P".into(),
            slug: None,
        })
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn versions_number_up_and_publish_once() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let op = store.operator();
    let t = template(&store, Rollout::Manual).await;
    assert_eq!(op.get_template(&t.slug).await.unwrap().id, t.id);
    assert_eq!(
        op.get_template(&t.id.to_string()).await.unwrap().slug,
        t.slug
    );
    let v1 = op
        .add_version(t.id, "version: 2\n", Some("first"), None)
        .await
        .unwrap();
    let v2 = op
        .add_version(t.id, "version: 2\n", None, None)
        .await
        .unwrap();
    assert_eq!((v1.version, v2.version), (1, 2));
    assert_eq!(v1.status, VersionStatus::Draft);
    assert!(op.latest_published(t.id).await.unwrap().is_none());
    let p = op.publish_version(t.id, 1).await.unwrap();
    assert_eq!(p.status, VersionStatus::Published);
    assert!(p.published_at.is_some());
    assert!(matches!(
        op.publish_version(t.id, 1).await,
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        op.delete_draft(t.id, 1).await,
        Err(StoreError::Conflict(_))
    ));
    op.delete_draft(t.id, 2).await.unwrap();
    assert!(matches!(
        op.get_version(t.id, 2).await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(op.latest_published(t.id).await.unwrap().unwrap().version, 1);
    let list = op.list_versions(t.id).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].document.is_none());
    assert_eq!(
        op.get_version(t.id, 1).await.unwrap().document.as_deref(),
        Some("version: 2\n")
    );
    assert!(op
        .list_templates()
        .await
        .unwrap()
        .iter()
        .any(|x| x.id == t.id));
}

#[tokio::test]
async fn instances_are_tenant_scoped() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let t = template(&store, Rollout::Manual).await;
    store
        .operator()
        .add_version(t.id, "version: 2\n", None, None)
        .await
        .unwrap();
    let (a, b) = (
        pg_test::new_tenant(&store).await,
        pg_test::new_tenant(&store).await,
    );
    let pa = project(&store, a).await;
    let ta = store.tenant(a);
    let inst = ta
        .create_instance(
            pa,
            t.id,
            1,
            &[("api".to_owned(), "https://x.io".to_owned())].into(),
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        ta.instance_for_project(pa).await.unwrap().unwrap().id,
        inst.id
    );
    ta.record_update(
        inst.id,
        None,
        1,
        true,
        &json!({"tools_created": ["a"]}),
        "op",
    )
    .await
    .unwrap();
    assert_eq!(ta.list_updates(pa, 10).await.unwrap().len(), 1);
    ta.update_instance_settings(pa, None, Some(Some(Rollout::Auto)), Some(true))
        .await
        .unwrap();
    let got = ta.instance_for_project(pa).await.unwrap().unwrap();
    assert_eq!((got.rollout, got.keep_removed), (Some(Rollout::Auto), true));
    assert_eq!(got.variables["api"], "https://x.io");

    let tb = store.tenant(b);
    assert!(tb.instance_for_project(pa).await.unwrap().is_none());
    assert!(tb.list_updates(pa, 10).await.unwrap().is_empty());
    // B can't attach an instance to A's project.
    assert!(tb
        .create_instance(pa, t.id, 1, &Default::default(), None, false)
        .await
        .is_err());
}

#[tokio::test]
async fn instances_behind_lists_only_auto_active() {
    let Some(store) = pg_test::store(NAME).await else {
        return;
    };
    let op = store.operator();
    let t = template(&store, Rollout::Auto).await;
    for _ in 0..2 {
        op.add_version(t.id, "version: 2\n", None, None)
            .await
            .unwrap();
    }
    let mk = |rollout: Option<Rollout>, version: i32| {
        let store = store.clone();
        let t = t.id;
        async move {
            let tenant = pg_test::new_tenant(&store).await;
            let p = project(&store, tenant).await;
            store
                .tenant(tenant)
                .create_instance(p, t, version, &Default::default(), rollout, false)
                .await
                .unwrap();
            (tenant, p)
        }
    };
    let (_, behind) = mk(None, 1).await;
    let (_, manual) = mk(Some(Rollout::Manual), 1).await;
    let (_, current) = mk(None, 2).await;
    let (suspended, sp) = mk(Some(Rollout::Auto), 1).await;
    op.set_status(suspended, TenantStatus::Suspended)
        .await
        .unwrap();

    let rows = op.instances_behind(t.id, 2).await.unwrap();
    let projects: Vec<Uuid> = rows.iter().map(|(_, i)| i.project_id).collect();
    assert_eq!(
        projects,
        [behind],
        "manual {manual}, current {current}, suspended {sp}"
    );
}

// ---- Syncing an instance to a version ----

use std::collections::{BTreeMap, BTreeSet};

use forge_core::{AuthConfigInput, PromptInput, ResourceInput, Source, ToolInput};
use forge_store::{SyncTool, TemplateSync, TenantStore};

fn http(name: &str, desc: &str) -> ToolInput {
    serde_json::from_value(json!({
        "name": name, "description": desc,
        "kind": { "type": "http", "method": "GET", "base_url": "https://api.x.io", "path_template": "/" }
    }))
    .unwrap()
}

fn st(key: &str, input: ToolInput, auth: Option<&str>, overridable: &[&str]) -> SyncTool {
    SyncTool {
        key: key.into(),
        input,
        auth: auth.map(str::to_owned),
        connection: None,
        overridable: overridable
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<BTreeSet<_>>(),
        needs_setup: false,
        secret: None,
    }
}

fn bearer(token_url: Option<&str>) -> AuthConfigInput {
    let kind = match token_url {
        None => json!({ "type": "bearer" }),
        Some(u) => json!({ "type": "oauth2_client_credentials", "token_url": u, "client_id": "c" }),
    };
    serde_json::from_value(json!({ "name": "op", "kind": kind, "secret_ref": "sealed:key" }))
        .unwrap()
}

struct Fixture {
    ts: TenantStore,
    project: Uuid,
    template: Uuid,
    vars: BTreeMap<String, String>,
}

async fn fixture() -> Option<Fixture> {
    let store = pg_test::store(NAME).await?;
    let t = template(&store, Rollout::Manual).await;
    let tenant = pg_test::new_tenant(&store).await;
    let project = project(&store, tenant).await;
    let ts = store.tenant(tenant);
    ts.create_instance(project, t.id, 1, &Default::default(), None, false)
        .await
        .unwrap();
    Some(Fixture {
        ts,
        project,
        template: t.id,
        vars: BTreeMap::new(),
    })
}

impl Fixture {
    async fn sync(
        &self,
        version: i32,
        auths: &[AuthConfigInput],
        tools: &[SyncTool],
        keep_removed: bool,
        dry_run: bool,
    ) -> forge_store::SyncReport {
        let r = self
            .ts
            .sync_template(
                self.project,
                &TemplateSync {
                    template_id: self.template,
                    version,
                    variables: &self.vars,
                    auths,
                    conns: &[],
                    tools,
                    resources: &[],
                    prompts: &[],
                    keep_removed,
                    dry_run,
                    expect: None,
                },
            )
            .await
            .unwrap();
        r
    }

    async fn tool(&self, name: &str) -> Option<forge_core::ToolDef> {
        self.ts
            .list_tools(self.project)
            .await
            .unwrap()
            .into_iter()
            .find(|t| t.name == name)
    }
}

const DEFAULTS: &[&str] = &[
    "enabled",
    "description",
    "tags",
    "response_shape",
    "require_approval",
];

#[tokio::test]
async fn sync_first_creates_everything() {
    let Some(f) = fixture().await else { return };
    let resource: ResourceInput =
        serde_json::from_value(json!({ "name": "guide", "content": "x" })).unwrap();
    let prompt: PromptInput =
        serde_json::from_value(json!({ "name": "hi", "template": "Hi" })).unwrap();
    let tools = [st("list", http("list_items", "List"), Some("op"), DEFAULTS)];
    let r =
        f.ts.sync_template(
            f.project,
            &TemplateSync {
                template_id: f.template,
                version: 1,
                variables: &f.vars,
                auths: &[bearer(None)],
                conns: &[],
                tools: &tools,
                resources: std::slice::from_ref(&resource),
                prompts: std::slice::from_ref(&prompt),
                keep_removed: false,
                dry_run: false,
                expect: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(r.tools_created, ["list_items"]);
    assert_eq!(r.auths.created, ["op"]);
    assert_eq!(r.resources.created, ["guide"]);
    assert_eq!(r.prompts.created, ["hi"]);
    let t = f.tool("list_items").await.unwrap();
    assert_eq!(
        t.source,
        Source::Template {
            template_id: f.template,
            key: "list".into()
        }
    );
    let auth = &f.ts.list_auth_configs(f.project).await.unwrap()[0];
    assert_eq!(t.kind.auth_ref(), Some(auth.id));
}

#[tokio::test]
async fn sync_edits_within_policy_survive() {
    let Some(f) = fixture().await else { return };
    f.sync(
        1,
        &[],
        &[st("list", http("list_items", "v1"), None, DEFAULTS)],
        false,
        false,
    )
    .await;
    let t = f.tool("list_items").await.unwrap();
    let mut edit = t.input();
    edit.description = "Mine".into();
    f.ts.update_tool(f.project, t.id, &edit).await.unwrap();
    let r = f
        .sync(
            2,
            &[],
            &[
                st("list", http("list_items", "v2"), None, DEFAULTS),
                st("new", http("new_tool", "n"), None, DEFAULTS),
            ],
            false,
            false,
        )
        .await;
    assert_eq!(f.tool("list_items").await.unwrap().description, "Mine");
    assert_eq!(r.tools_created, ["new_tool"]);
    assert!(r.overrides_dropped.is_empty());
    let inst = f.ts.instance_for_project(f.project).await.unwrap().unwrap();
    assert_eq!(inst.version, 2);
}

#[tokio::test]
async fn sync_edits_outside_policy_are_dropped_and_listed() {
    let Some(f) = fixture().await else { return };
    f.sync(
        1,
        &[],
        &[st("list", http("list_items", "v1"), None, DEFAULTS)],
        false,
        false,
    )
    .await;
    let t = f.tool("list_items").await.unwrap();
    let mut edit = t.input();
    edit.description = "Mine".into();
    f.ts.update_tool(f.project, t.id, &edit).await.unwrap();
    let r = f
        .sync(
            2,
            &[],
            &[st("list", http("list_items", "v2"), None, &["enabled"])],
            false,
            false,
        )
        .await;
    let t = f.tool("list_items").await.unwrap();
    assert_eq!(t.description, "v2");
    assert_eq!(
        r.overrides_dropped,
        [("list_items".to_owned(), "description".to_owned())]
    );
    assert!(!t.overrides.fields.contains("description"));
}

#[tokio::test]
async fn sync_removed_tools_deleted_or_disabled() {
    let Some(f) = fixture().await else { return };
    let both = [
        st("a", http("a", "a"), None, DEFAULTS),
        st("b", http("b", "b"), None, DEFAULTS),
    ];
    let only_a = [st("a", http("a", "a"), None, DEFAULTS)];
    f.sync(1, &[], &both, false, false).await;
    let r = f.sync(2, &[], &only_a, true, false).await;
    assert_eq!(r.tools_disabled, ["b"]);
    assert!(!f.tool("b").await.unwrap().enabled);
    let r = f.sync(3, &[], &only_a, false, false).await;
    assert_eq!(r.tools_removed, ["b"]);
    assert!(f.tool("b").await.is_none());
}

#[tokio::test]
async fn sync_auth_change_keeps_tool_reference() {
    let Some(f) = fixture().await else { return };
    let tools = [st("list", http("list_items", "l"), Some("op"), DEFAULTS)];
    f.sync(
        1,
        &[bearer(Some("https://a.io/token"))],
        &tools,
        false,
        false,
    )
    .await;
    let before = f.ts.list_auth_configs(f.project).await.unwrap()[0].id;
    let r = f
        .sync(
            2,
            &[bearer(Some("https://b.io/token"))],
            &tools,
            false,
            false,
        )
        .await;
    assert_eq!(r.auths.updated, ["op"]);
    let auths = f.ts.list_auth_configs(f.project).await.unwrap();
    assert_eq!((auths.len(), auths[0].id), (1, before));
    assert_eq!(
        f.tool("list_items").await.unwrap().kind.auth_ref(),
        Some(before)
    );
    // An auth config no longer in the version goes once nothing uses it.
    let r = f
        .sync(
            3,
            &[],
            &[st("list", http("list_items", "l"), None, DEFAULTS)],
            false,
            false,
        )
        .await;
    assert_eq!(r.auths.removed, ["op"]);
}

#[tokio::test]
async fn sync_needs_setup_disables() {
    let Some(f) = fixture().await else { return };
    let mut t = st("list", http("list_items", "l"), None, DEFAULTS);
    t.needs_setup = true;
    let r = f.sync(1, &[], &[t], false, false).await;
    assert_eq!(r.needs_setup, ["list_items"]);
    assert!(!f.tool("list_items").await.unwrap().enabled);
    f.sync(
        1,
        &[],
        &[st("list", http("list_items", "l"), None, DEFAULTS)],
        false,
        false,
    )
    .await;
    assert!(f.tool("list_items").await.unwrap().enabled);
}

#[tokio::test]
async fn sync_dry_run_writes_nothing() {
    let Some(f) = fixture().await else { return };
    let r = f
        .sync(
            2,
            &[bearer(None)],
            &[st("list", http("list_items", "l"), Some("op"), DEFAULTS)],
            false,
            true,
        )
        .await;
    assert_eq!(r.tools_created, ["list_items"]);
    assert!(f.ts.list_tools(f.project).await.unwrap().is_empty());
    assert!(f.ts.list_auth_configs(f.project).await.unwrap().is_empty());
    assert_eq!(
        f.ts.instance_for_project(f.project)
            .await
            .unwrap()
            .unwrap()
            .version,
        1
    );
}

#[tokio::test]
async fn sync_concurrent_syncs_apply_once() {
    let Some(f) = fixture().await else { return };
    let tools = [
        st("a", http("a", "a"), None, DEFAULTS),
        st("b", http("b", "b"), None, DEFAULTS),
    ];
    let (r1, r2) = tokio::join!(
        f.sync(1, &[], &tools, false, false),
        f.sync(1, &[], &tools, false, false)
    );
    let created = r1.tools_created.len() + r2.tools_created.len();
    assert_eq!(created, 2, "{r1:?} {r2:?}");
    assert_eq!(f.ts.list_tools(f.project).await.unwrap().len(), 2);
}

#[tokio::test]
async fn sync_removing_a_chained_tool_is_reported() {
    let Some(f) = fixture().await else { return };
    let chain: ToolInput = serde_json::from_value(json!({
        "name": "both", "description": "c",
        "kind": { "type": "chain", "steps": [{ "tool": "a" }, { "tool": "b" }] }
    }))
    .unwrap();
    f.sync(
        1,
        &[],
        &[
            st("a", http("a", "a"), None, DEFAULTS),
            st("b", http("b", "b"), None, DEFAULTS),
            st("both", chain.clone(), None, DEFAULTS),
        ],
        false,
        false,
    )
    .await;
    let r = f
        .sync(
            2,
            &[],
            &[
                st("a", http("a", "a"), None, DEFAULTS),
                st("both", chain, None, DEFAULTS),
            ],
            false,
            false,
        )
        .await;
    assert_eq!(r.tools_removed, ["b"]);
    assert_eq!(r.broken_chains, ["both"]);
}

#[tokio::test]
async fn sync_refuses_a_stale_instance() {
    let Some(f) = fixture().await else { return };
    f.sync(
        2,
        &[],
        &[st("a", http("a", "a"), None, DEFAULTS)],
        false,
        false,
    )
    .await;
    // A sync decided on version 1 (read before the move to 2) is refused.
    let vars = BTreeMap::new();
    let r =
        f.ts.sync_template(
            f.project,
            &TemplateSync {
                template_id: f.template,
                version: 1,
                variables: &vars,
                auths: &[],
                conns: &[],
                tools: &[],
                resources: &[],
                prompts: &[],
                keep_removed: false,
                dry_run: false,
                expect: Some((1, &vars)),
            },
        )
        .await;
    assert!(
        matches!(r, Err(forge_store::StoreError::Conflict(_))),
        "{r:?}"
    );
    assert!(f.tool("a").await.is_some());
    assert_eq!(
        f.ts.instance_for_project(f.project)
            .await
            .unwrap()
            .unwrap()
            .version,
        2
    );
}

#[tokio::test]
async fn sync_chain_calling_a_disabled_tool_is_reported() {
    let Some(f) = fixture().await else { return };
    let chain: ToolInput = serde_json::from_value(json!({
        "name": "both", "description": "c",
        "kind": { "type": "chain", "steps": [{ "tool": "a" }, { "tool": "b" }] }
    }))
    .unwrap();
    f.sync(
        1,
        &[],
        &[
            st("a", http("a", "a"), None, DEFAULTS),
            st("b", http("b", "b"), None, DEFAULTS),
            st("both", chain.clone(), None, DEFAULTS),
        ],
        false,
        false,
    )
    .await;
    let r = f
        .sync(
            2,
            &[],
            &[
                st("a", http("a", "a"), None, DEFAULTS),
                st("both", chain, None, DEFAULTS),
            ],
            true,
            false,
        )
        .await;
    assert_eq!(r.tools_disabled, ["b"]);
    assert_eq!(r.broken_chains, ["both"]);
}

#[tokio::test]
async fn sync_needs_setup_clears_an_enabled_edit() {
    let Some(f) = fixture().await else { return };
    let mut t = st("list", http("list_items", "l"), None, DEFAULTS);
    t.needs_setup = true;
    f.sync(1, &[], &[t.clone()], false, false).await;
    // The operator turns it on by hand (an `enabled` edit) after setup.
    let def = f.tool("list_items").await.unwrap();
    let mut on = def.input();
    on.enabled = true;
    f.ts.update_tool(f.project, def.id, &on).await.unwrap();
    // A later version needs a new secret: off again until it's set.
    f.sync(2, &[], &[t], false, false).await;
    assert!(!f.tool("list_items").await.unwrap().enabled);
    // Once it's set, the tool comes back on.
    f.sync(
        2,
        &[],
        &[st("list", http("list_items", "l"), None, DEFAULTS)],
        false,
        false,
    )
    .await;
    assert!(f.tool("list_items").await.unwrap().enabled);
}
