//! Templates and template instances through the operator API.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::{Hosted, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

const DB: &str = env!("CARGO_CRATE_NAME");

fn doc(version_note: &str, extra_tool: bool, overridable: &str) -> String {
    let mut d = format!(
        r#"version: 2
variables:
  api: {{ type: url }}
secrets:
  key: {{ description: "API key" }}
overridable: {overridable}
auth_configs:
- name: op
  kind: {{ type: bearer }}
  secret_ref: "{{{{secret.key}}}}"
tools:
- name: list_items
  key: list
  description: "List items ({version_note})"
  auth: op
  kind: {{ type: http, method: GET, base_url: "{{{{var.api}}}}/v1", path_template: /items }}
"#
    );
    if extra_tool {
        d.push_str(
            "- name: get_item\n  description: Get an item\n  kind: { type: http, method: GET, base_url: \"{{var.api}}/v1\", path_template: /item }\n",
        );
    }
    d
}

fn slug(prefix: &str) -> String {
    format!("{prefix}{}", &Uuid::new_v4().simple().to_string()[..10])
}

struct T {
    h: Hosted,
    template: String,
    tenant: String,
}

async fn setup() -> Option<T> {
    let h = Hosted::start(DB, false).await?;
    let template = slug("tpl");
    h.ok(
        Method::POST,
        "/templates",
        json!({ "slug": template, "name": "CRM" }),
    )
    .await;
    let tenant = slug("t");
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": tenant, "name": "Acme" }),
    )
    .await;
    Some(T {
        h,
        template,
        tenant,
    })
}

impl T {
    async fn version(&self, document: &str) -> i64 {
        let v = self
            .h
            .ok(
                Method::POST,
                &format!("/templates/{}/versions", self.template),
                json!({ "document": document }),
            )
            .await;
        let n = v["version"].as_i64().unwrap();
        self.h
            .ok(
                Method::POST,
                &format!("/templates/{}/versions/{n}/publish", self.template),
                Value::Null,
            )
            .await;
        n
    }

    async fn instantiate(&self, project: &str) -> Value {
        self.h
            .ok(
                Method::POST,
                &format!("/tenants/{}/projects?dry_run=false", self.tenant),
                json!({
                    "slug": project, "name": "CRM", "template": self.template,
                    "variables": { "api": "https://api.example.com" }
                }),
            )
            .await
    }

    fn p(&self, project: &str, rest: &str) -> String {
        format!("/tenants/{}/projects/{project}{rest}", self.tenant)
    }
}

#[tokio::test]
async fn draft_publish_instantiate() {
    let Some(t) = setup().await else { return };
    t.version(&doc("v1", false, "[description, enabled]")).await;
    let r = t.instantiate("crm").await;
    assert_eq!(r["report"]["tools_created"], json!(["list_items"]));
    assert_eq!(r["policy"]["needs_setup"], json!(["list_items"]));
    assert_eq!(r["instance"]["version"], 1);

    t.h.ok(
        Method::PUT,
        &format!("/tenants/{}/secrets/key", t.tenant),
        json!({ "value": "s3cret" }),
    )
    .await;
    // Re-applying the version once the secret is set turns the tool on.
    let up =
        t.h.ok(Method::POST, &t.p("crm", "/update"), json!({}))
            .await;
    assert_eq!((up["from"].as_i64(), up["to"].as_i64()), (Some(1), Some(1)));
    t.h.allow_keys(&t.tenant).await;
    let key =
        t.h.ok(
            Method::POST,
            &t.p("crm", "/keys"),
            json!({ "name": "agent", "owner": t.h.owner(&t.tenant).await }),
        )
        .await["key"]
            .as_str()
            .unwrap()
            .to_owned();
    let c = t.h.connect(&t.tenant, "crm", &key).await;
    let tools = c.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "list_items");
    let secrets =
        t.h.ok(
            Method::GET,
            &format!("/tenants/{}/secrets", t.tenant),
            Value::Null,
        )
        .await;
    assert_eq!(secrets[0]["used_by"], json!(["op"]), "{secrets}");
}

#[tokio::test]
async fn drafts_cant_be_instantiated() {
    let Some(t) = setup().await else { return };
    t.h.ok(
        Method::POST,
        &format!("/templates/{}/versions", t.template),
        json!({ "document": doc("v1", false, "[description]") }),
    )
    .await;
    let (st, v) =
        t.h.api(
            Method::POST,
            &format!("/tenants/{}/projects?dry_run=false", t.tenant),
            BOOT,
            json!({ "slug": "crm", "name": "CRM", "template": t.template, "version": 1,
                    "variables": { "api": "https://api.example.com" } }),
        )
        .await;
    assert_eq!(st, 409, "{v}");
}

#[tokio::test]
async fn bad_document_is_422_with_paths() {
    let Some(t) = setup().await else { return };
    let bad = doc("v1", false, "[description]").replace("List items", "Use {{var.api}}");
    let (st, v) =
        t.h.api(
            Method::POST,
            &format!("/templates/{}/versions", t.template),
            BOOT,
            json!({ "document": bad }),
        )
        .await;
    assert_eq!(st, 422, "{v}");
    let fields = v["error"]["fields"].to_string();
    assert!(fields.contains("tools[0].description"), "{v}");
}

#[tokio::test]
async fn update_keeps_operator_edits() {
    let Some(t) = setup().await else { return };
    t.version(&doc("v1", false, "[description, enabled]")).await;
    t.instantiate("crm").await;
    t.h.ok(
        Method::PATCH,
        &t.p("crm", "/tools/list_items"),
        json!({ "description": "Our list" }),
    )
    .await;
    t.version(&doc("v2", true, "[description, enabled]")).await;
    let up =
        t.h.ok(Method::POST, &t.p("crm", "/update"), json!({}))
            .await;
    assert_eq!(up["to"], 2);
    assert_eq!(up["report"]["tools_created"], json!(["get_item"]));
    let ts = t.h.state.store.tenant(
        t.h.state
            .store
            .operator()
            .tenant_by_slug(&t.tenant)
            .await
            .unwrap()
            .id,
    );
    let p = ts.get_project_by_slug("crm").await.unwrap();
    let tool = ts.get_tool_by_name(p.id, "list_items").await.unwrap();
    assert_eq!(tool.description, "Our list");
    let updates =
        t.h.ok(Method::GET, &t.p("crm", "/updates"), Value::Null)
            .await;
    assert_eq!(updates.as_array().unwrap().len(), 2, "{updates}");
    assert_eq!(updates[0]["to_version"], 2);
    assert_eq!(updates[0]["ok"], true);
}

#[tokio::test]
async fn patch_tool_refuses_template_fields() {
    let Some(t) = setup().await else { return };
    t.version(&doc("v1", false, "[enabled]")).await;
    t.instantiate("crm").await;
    let (st, v) =
        t.h.api(
            Method::PATCH,
            &t.p("crm", "/tools/list_items"),
            BOOT,
            json!({ "description": "Mine" }),
        )
        .await;
    assert_eq!(st, 422, "{v}");
    assert!(
        v.to_string().contains("description is set by the template"),
        "{v}"
    );
    let (st, v) =
        t.h.api(
            Method::PATCH,
            &t.p("crm", "/tools/list_items"),
            BOOT,
            json!({ "enabled": true }),
        )
        .await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn policy_change_fails_update_and_records_it() {
    let Some(t) = setup().await else { return };
    t.version(&doc("v1", false, "[description]")).await;
    t.instantiate("crm").await;
    // The tenant may now only reach one host, which v2 doesn't use.
    t.h.ok(
        Method::PATCH,
        &format!("/tenants/{}", t.tenant),
        json!({ "policy": { "egress": { "mode": "allowlist", "hosts": ["only.example.org"] } } }),
    )
    .await;
    t.version(&doc("v2", true, "[description]")).await;
    let (st, v) =
        t.h.api(Method::POST, &t.p("crm", "/update"), BOOT, json!({}))
            .await;
    assert_eq!(st, 422, "{v}");
    assert_eq!(v["error"]["code"], "policy");
    let updates =
        t.h.ok(Method::GET, &t.p("crm", "/updates"), Value::Null)
            .await;
    assert_eq!(updates[0]["ok"], false, "{updates}");
    assert_eq!(updates[0]["to_version"], 2);
    let inst =
        t.h.ok(Method::PATCH, &t.p("crm", "/instance"), json!({}))
            .await;
    assert_eq!(inst["instance"]["version"], 1, "{inst}");
}

#[tokio::test]
async fn instance_variables_reapply() {
    let Some(t) = setup().await else { return };
    t.version(&doc("v1", false, "[description]")).await;
    t.instantiate("crm").await;
    let r =
        t.h.ok(
            Method::PATCH,
            &t.p("crm", "/instance"),
            json!({ "variables": { "api": "https://eu.example.com" }, "rollout": "auto" }),
        )
        .await;
    assert_eq!(r["instance"]["variables"]["api"], "https://eu.example.com");
    assert_eq!(r["instance"]["rollout"], "auto");
    assert_eq!(r["report"]["tools_updated"], json!(["list_items"]), "{r}");
    let (st, v) =
        t.h.api(
            Method::PATCH,
            &t.p("crm", "/instance"),
            BOOT,
            json!({ "variables": { "api": "https://a.com@evil.com" } }),
        )
        .await;
    assert_eq!(st, 422, "{v}");
}

#[tokio::test]
async fn scopes_enforced() {
    let Some(t) = setup().await else { return };
    let token =
        t.h.ok(
            Method::POST,
            "/tokens",
            json!({ "name": "w", "scopes": ["tenants:write", "tenants:read"] }),
        )
        .await["token"]
            .as_str()
            .unwrap()
            .to_owned();
    let (st, _) =
        t.h.api(
            Method::POST,
            "/templates",
            &token,
            json!({ "slug": slug("x"), "name": "X" }),
        )
        .await;
    assert_eq!(st, 403);
    let (st, _) =
        t.h.api(Method::GET, "/templates", &token, Value::Null)
            .await;
    assert_eq!(st, 403);
}

// ---- Auto rollout ----

/// An auto-rollout template at v1 with an instance per new tenant.
async fn auto_setup(h: &Hosted, tenants: usize) -> (String, Vec<String>) {
    let template = slug("tpl");
    h.ok(
        Method::POST,
        "/templates",
        json!({ "slug": template, "name": "CRM", "rollout": "auto" }),
    )
    .await;
    let v = h
        .ok(
            Method::POST,
            &format!("/templates/{template}/versions"),
            json!({ "document": doc("v1", false, "[description]") }),
        )
        .await;
    assert_eq!(v["version"], 1);
    h.ok(
        Method::POST,
        &format!("/templates/{template}/versions/1/publish"),
        Value::Null,
    )
    .await;
    let mut names = Vec::new();
    for _ in 0..tenants {
        let tenant = slug("t");
        h.ok(
            Method::POST,
            "/tenants",
            json!({ "slug": tenant, "name": "T" }),
        )
        .await;
        h.ok(
            Method::POST,
            &format!("/tenants/{tenant}/projects?dry_run=false"),
            json!({ "slug": "crm", "name": "CRM", "template": template,
                    "variables": { "api": "https://api.example.com" } }),
        )
        .await;
        names.push(tenant);
    }
    (template, names)
}

async fn publish_v2_and_wait(h: &Hosted, template: &str) -> Value {
    h.ok(
        Method::POST,
        &format!("/templates/{template}/versions"),
        json!({ "document": doc("v2", true, "[description]") }),
    )
    .await;
    h.ok(
        Method::POST,
        &format!("/templates/{template}/versions/2/publish"),
        Value::Null,
    )
    .await;
    for _ in 0..50 {
        let st = h
            .ok(
                Method::GET,
                &format!("/templates/{template}/rollout"),
                Value::Null,
            )
            .await;
        if st["running"] == false {
            return st;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the rollout didn't finish in 5 s");
}

async fn last_update(h: &Hosted, tenant: &str) -> Value {
    h.ok(
        Method::GET,
        &format!("/tenants/{tenant}/projects/crm/updates"),
        Value::Null,
    )
    .await[0]
        .clone()
}

#[tokio::test]
async fn rollout_publish_updates_auto_instances() {
    let Some(h) = Hosted::start(DB, false).await else {
        return;
    };
    let (template, tenants) = auto_setup(&h, 3).await;
    // The third opts out.
    h.ok(
        Method::PATCH,
        &format!("/tenants/{}/projects/crm/instance", tenants[2]),
        json!({ "rollout": "manual" }),
    )
    .await;
    let st = publish_v2_and_wait(&h, &template).await;
    assert_eq!(st["latest"], 2);
    assert_eq!(st["instances"]["2"], 2, "{st}");
    assert_eq!(st["instances"]["1"], 1, "{st}");
    for t in &tenants[..2] {
        let u = last_update(&h, t).await;
        assert_eq!(
            (u["to_version"].as_i64(), u["by"].as_str()),
            (Some(2), Some("rollout")),
            "{u}"
        );
        assert_eq!(u["ok"], true);
    }
    assert_eq!(last_update(&h, &tenants[2]).await["to_version"], 1);
}

#[tokio::test]
async fn rollout_continues_past_failures() {
    let Some(h) = Hosted::start(DB, false).await else {
        return;
    };
    let (template, tenants) = auto_setup(&h, 3).await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{}", tenants[1]),
        json!({ "policy": { "egress": { "mode": "allowlist", "hosts": ["only.example.org"] } } }),
    )
    .await;
    let st = publish_v2_and_wait(&h, &template).await;
    assert_eq!(st["instances"]["2"], 2, "{st}");
    let bad = last_update(&h, &tenants[1]).await;
    assert_eq!(
        (bad["ok"].as_bool(), bad["to_version"].as_i64()),
        (Some(false), Some(2)),
        "{bad}"
    );
    for t in [&tenants[0], &tenants[2]] {
        assert_eq!(last_update(&h, t).await["ok"], true);
    }
}

#[tokio::test]
async fn removed_variable_doesnt_strand_instance() {
    let Some(t) = setup().await else { return };
    let with_region = doc("v1", false, "[description]").replacen(
        "variables:\n",
        "variables:\n  region: { type: string }\n",
        1,
    );
    t.version(&with_region).await;
    t.h.ok(
        Method::POST,
        &format!("/tenants/{}/projects?dry_run=false", t.tenant),
        json!({ "slug": "crm", "name": "CRM", "template": t.template,
                "variables": { "api": "https://api.example.com", "region": "eu" } }),
    )
    .await;
    // v2 no longer declares `region`; the stored value doesn't block the update.
    t.version(&doc("v2", false, "[description]")).await;
    let up =
        t.h.ok(Method::POST, &t.p("crm", "/update"), json!({}))
            .await;
    assert_eq!(up["to"], 2, "{up}");
    // A variable can be unset with null; an unknown one is still refused.
    let r =
        t.h.ok(
            Method::PATCH,
            &t.p("crm", "/instance"),
            json!({ "variables": { "region": null } }),
        )
        .await;
    assert!(r["instance"]["variables"].get("region").is_none(), "{r}");
    let (st, v) =
        t.h.api(
            Method::PATCH,
            &t.p("crm", "/instance"),
            BOOT,
            json!({ "variables": { "nope": "x" } }),
        )
        .await;
    assert_eq!(st, 422, "{v}");
}
