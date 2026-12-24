//! The API description against a running server: every endpoint needs
//! exactly the permissions it documents, takes its documented example, and
//! answers with the documented fields.

mod hosted_common;

use std::collections::{BTreeSet, HashMap};

use forge_store::OPERATOR_SCOPES;
use hosted_common::{Hosted, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

const DB: &str = env!("CARGO_CRATE_NAME");
const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

struct Op {
    id: String,
    method: Method,
    path: String,
    scopes: Vec<String>,
    body: Value,
}

fn doc() -> Value {
    serde_json::from_str(include_str!("../src/hosted/openapi.json")).unwrap()
}

fn operations(doc: &Value) -> Vec<Op> {
    let mut out = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for m in METHODS {
            let Some(o) = item.get(m) else { continue };
            out.push(Op {
                id: o["operationId"].as_str().unwrap().to_owned(),
                method: m.to_uppercase().parse().unwrap(),
                path: path.trim_start_matches("/operator/v1").to_owned(),
                scopes: match &o["x-scope"] {
                    Value::String(s) => vec![s.clone()],
                    Value::Array(a) => a.iter().map(|s| s.as_str().unwrap().to_owned()).collect(),
                    _ => vec![],
                },
                body: o["requestBody"]["content"]["application/json"]["example"].clone(),
            });
        }
    }
    out
}

/// A unique tenant with one project holding one tool.
async fn setup(h: &Hosted) -> (String, String) {
    let slug = format!("t{}", &Uuid::new_v4().simple().to_string()[..10]);
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": slug, "name": "Acme", "admin_login": "alex", "admin_email": "a@x.io" }),
    )
    .await;
    let p = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/api/projects"),
            json!({ "name": "Orders", "slug": "orders" }),
        )
        .await;
    (slug, p["id"].as_str().unwrap().to_owned())
}

fn fill(path: &str, tenant: &str, project: &str) -> String {
    let mut out = path
        .replace("{tenant}", tenant)
        .replace("{project_id}", project)
        .replace("{project}", "orders")
        .replace("{version}", "1")
        .replace("{name}", "SOME_SECRET")
        .replace("{domain}", "mcp.example.com")
        .replace("{template}", "no-such-template")
        .replace("{tool}", "no_such_tool");
    while let (Some(a), Some(b)) = (out.find('{'), out.find('}')) {
        out.replace_range(a..=b, &Uuid::new_v4().to_string());
    }
    if path.ends_with("/calls") {
        out.push_str("?project=orders");
    }
    if path.ends_with("/mcp-resources/read") {
        out.push_str("?uri=forge://resources/none");
    }
    out
}

struct Tokens(HashMap<Vec<String>, String>);

impl Tokens {
    async fn with(&mut self, h: &Hosted, mut scopes: Vec<String>) -> String {
        scopes.sort();
        if let Some(t) = self.0.get(&scopes) {
            return t.clone();
        }
        let name = format!("t-{}", Uuid::new_v4().simple());
        let made = h
            .ok(
                Method::POST,
                "/tokens",
                json!({ "name": name, "scopes": scopes }),
            )
            .await;
        let token = made["token"].as_str().unwrap().to_owned();
        self.0.insert(scopes, token.clone());
        token
    }
}

#[tokio::test]
async fn endpoints_need_exactly_the_documented_permissions() {
    let Some(h) = Hosted::start(DB, false).await else {
        return;
    };
    let (tenant, project) = setup(&h).await;
    let mut ops = operations(&doc());
    // The ones that end the tenant or project run last.
    ops.sort_by_key(|o| match o.id.as_str() {
        "delete-project" => 1,
        "suspend-tenant" => 2,
        "resume-tenant" => 3,
        "delete-tenant" => 4,
        _ => 0,
    });
    let mut tokens = Tokens(HashMap::new());
    let mut bad = Vec::new();
    for o in ops.iter().filter(|o| !o.scopes.is_empty()) {
        let path = fill(&o.path, &tenant, &project);
        for missing in &o.scopes {
            let rest = OPERATOR_SCOPES
                .iter()
                .filter(|s| *s != missing)
                .map(|s| s.to_string())
                .collect();
            let t = tokens.with(&h, rest).await;
            let (status, v) = h.api(o.method.clone(), &path, &t, o.body.clone()).await;
            if status != 403 {
                bad.push(format!("{}: {status} without {missing}: {v}", o.id));
            }
        }
    }
    for o in &ops {
        // A new token may not hold permissions its maker lacks.
        if o.id == "create-token" {
            continue;
        }
        let scopes = if o.scopes.is_empty() {
            vec!["usage:read".to_owned()]
        } else {
            o.scopes.clone()
        };
        let path = fill(&o.path, &tenant, &project);
        let t = tokens.with(&h, scopes).await;
        let (status, v) = h.api(o.method.clone(), &path, &t, o.body.clone()).await;
        if [400, 401, 403, 405, 415].contains(&status) || status >= 500 {
            bad.push(format!("{}: {status} as documented: {v}", o.id));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

fn resolve<'a>(doc: &'a Value, v: &'a Value) -> &'a Value {
    match v["$ref"].as_str() {
        Some(r) => doc.pointer(r.trim_start_matches('#')).unwrap(),
        None => v,
    }
}

/// Compares a real answer's fields with the documented ones.
fn v_null() -> &'static Value {
    static NULL: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| json!("null"));
    &NULL
}

fn compare(doc: &Value, schema: &Value, real: &Value, at: &str, bad: &mut Vec<String>) {
    let schema = resolve(doc, schema);
    if let Some(items) = real.as_array() {
        if let Some(first) = items.first() {
            compare(doc, &schema["items"], first, at, bad);
        }
        return;
    }
    let (Some(real), Some(props)) = (real.as_object(), schema["properties"].as_object()) else {
        return;
    };
    let got: BTreeSet<_> = real.keys().collect();
    let documented: BTreeSet<_> = props.keys().collect();
    if got != documented {
        bad.push(format!("{at}: answered {got:?}, documented {documented:?}"));
    }
    for (k, v) in real
        .iter()
        .filter(|(k, v)| v.is_null() && props.contains_key(*k))
    {
        let kind = &resolve(doc, &props[k])["type"];
        if !kind.is_null() && !kind.as_array().is_some_and(|t| t.contains(v_null())) {
            bad.push(format!("{at}: {k} is {v}, documented {kind}"));
        }
    }
    if let Some(items) = real.get("items") {
        compare(doc, &props["items"], items, at, bad);
    }
}

#[tokio::test]
async fn answers_have_the_documented_fields() {
    let Some(h) = Hosted::start(DB, false).await else {
        return;
    };
    let (tenant, project) = setup(&h).await;
    let doc = doc();
    let ops = operations(&doc);
    let mut bad = Vec::new();
    let mut check = |id: &str, status: u16, v: &Value| {
        let o = ops.iter().find(|o| o.id == id).unwrap();
        let entry = &doc["paths"][format!("/operator/v1{}", o.path)]
            [o.method.as_str().to_lowercase()]["responses"][status.to_string()];
        if !entry.is_object() {
            bad.push(format!("{id}: answered {status}: {v}"));
            return;
        }
        let schema = &entry["content"]["application/json"]["schema"];
        compare(&doc, schema, v, id, &mut bad);
    };
    let made = h
        .api(
            Method::POST,
            "/tokens",
            BOOT,
            json!({ "name": "never-expires", "scopes": ["tenants:read"] }),
        )
        .await;
    check("create-token", made.0, &made.1);
    // Setting a tenant up, the way the overview describes it.
    let t = format!("/tenants/{tenant}");
    let p = format!("{t}/api/projects/{project}");
    let bundle = "version: 2\nauth_configs:\n- name: api\n  kind: { type: bearer }\n  secret_ref: \"sealed:API_TOKEN\"\ntools:\n- name: list_items\n  description: List items\n  auth: api\n  kind: { type: http, method: GET, base_url: \"https://api.example.com\", path_template: /items }\n";
    let owner = h.owner(&tenant).await;
    h.allow_keys(&tenant).await;
    let steps = [
        (
            "import-project",
            Method::POST,
            format!("{t}/projects?dry_run=false"),
            json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
        ),
        (
            "set-secret",
            Method::PUT,
            format!("{t}/secrets/API_TOKEN"),
            json!({ "value": "x" }),
        ),
        (
            "patch-tool",
            Method::PATCH,
            format!("{t}/projects/shop/tools/list_items"),
            json!({ "enabled": true }),
        ),
        (
            "create-access-key",
            Method::POST,
            format!("{t}/projects/shop/keys"),
            json!({ "name": "k", "owner": owner }),
        ),
        (
            "create-resource",
            Method::POST,
            format!("{p}/resources"),
            json!({ "name": "r", "description": "A text", "content": "text" }),
        ),
        (
            "create-prompt",
            Method::POST,
            format!("{p}/prompts"),
            json!({ "name": "p", "template": "Hello" }),
        ),
        (
            "create-auth-config",
            Method::POST,
            format!("{p}/auth-configs"),
            json!({ "name": "a", "kind": { "type": "bearer" }, "secret_ref": "sealed:API_TOKEN" }),
        ),
        (
            "add-member",
            Method::POST,
            format!("{t}/members"),
            json!({ "email": "sam@example.com", "role": "member" }),
        ),
        (
            "create-webhook",
            Method::POST,
            "/webhooks".into(),
            json!({ "url": "https://example.com/hook", "events": ["*"] }),
        ),
    ];
    for (id, method, path, body) in steps {
        let (status, v) = h.api(method, &path, BOOT, body).await;
        check(id, status, &v);
    }
    // Then every list and read that needs no other id.
    let mut read = 0;
    for o in ops.iter().filter(|o| o.method == Method::GET) {
        let plain = o
            .path
            .replace("{tenant}", "")
            .replace("{project_id}", "")
            .replace("{project}", "");
        // The template history needs a project made from one.
        if plain.contains('{')
            || [
                "get-api-description",
                "read-mcp-resource",
                "list-template-updates",
            ]
            .contains(&o.id.as_str())
        {
            continue;
        }
        let path = fill(&o.path, &tenant, &project);
        let (status, v) = h.api(o.method.clone(), &path, BOOT, Value::Null).await;
        check(&o.id, status, &v);
        read += 1;
    }
    assert!(read > 25, "only {read} reads");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[tokio::test]
async fn addresses_carry_the_port_the_caller_used() {
    let Some(h) = Hosted::start(DB, false).await else {
        return;
    };
    let (tenant, _) = setup(&h).await;
    let port = h.url("x", "/").split(':').nth(2).unwrap().replace('/', "");
    let doc = h.ok(Method::GET, "/openapi.json", Value::Null).await;
    let url = doc["servers"][0]["url"].as_str().unwrap().to_owned();
    assert!(url.ends_with(&format!(":{port}")), "{url}");
    let list = h
        .ok(
            Method::GET,
            &format!("/tenants/{tenant}/mcp-endpoints"),
            Value::Null,
        )
        .await;
    let url = list[0]["url"].as_str().unwrap();
    assert!(url.contains(&format!(":{port}/")), "{url}");
}
