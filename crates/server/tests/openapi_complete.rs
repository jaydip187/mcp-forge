//! The operator API's description (`openapi.json`, shown in the dashboard's
//! Settings) lists exactly the served routes, and every entry is complete.

use std::collections::BTreeSet;
use std::path::Path;

use forge_store::OPERATOR_SCOPES;
use serde_json::Value;

const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

const CATEGORIES: &[(&str, &[&str])] = &[
    (
        "tenant",
        &[
            "Tenants",
            "Secrets",
            "Members and users",
            "Connected apps",
            "Domains",
            "Branding",
            "Install branding",
            "Usage and audit",
            "Webhooks",
            "Templates",
            "Signing keys",
            "API tokens",
        ],
    ),
    (
        "project",
        &[
            "Projects",
            "Tools",
            "Auth",
            "Databases",
            "Context",
            "Specs and import",
            "Calls",
            "Access keys",
            "Publishing and updates",
        ],
    ),
];

fn doc() -> Value {
    serde_json::from_str(include_str!("../src/hosted/openapi.json")).unwrap()
}

fn source(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// `(method, path)` of every `.route("…", …)` in `src`, except refused ones.
fn routes(src: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in src.split(".route(").skip(1) {
        let Some(rest) = part.trim_start().strip_prefix('"') else {
            continue; // built with format!: not an operator route
        };
        let (path, rest) = rest.split_once('"').unwrap();
        let mut depth = 1;
        let end = rest
            .char_indices()
            .find(|(_, c)| {
                depth += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                depth == 0
            })
            .map(|(i, _)| i)
            .expect("a closed .route(…)");
        let handlers = &rest[..end];
        for m in METHODS {
            let called = handlers.match_indices(&format!("{m}(")).any(|(i, _)| {
                !handlers[..i].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            });
            if called {
                out.push((m.to_owned(), path.to_owned()));
            }
        }
    }
    out
}

/// Parameter names differ between code and docs only in spelling.
fn plain(path: &str) -> String {
    path.split('/')
        .map(|s| if s.starts_with('{') { "{}" } else { s })
        .collect::<Vec<_>>()
        .join("/")
}

fn served() -> BTreeSet<(String, String)> {
    let mut all = BTreeSet::new();
    for f in [
        "operator_api",
        "tokens_api",
        "approvals",
        "templates/api",
        "my_projects",
        "managed_projects",
        "project_secrets",
        "user_check",
        "people_api",
        "usage_api",
        "webhooks",
        "identity",
        "domains",
        "branding",
        "brand_api",
    ] {
        for (m, p) in routes(&source(&format!("hosted/{f}.rs"))) {
            // The same files hold public pages, which aren't this API.
            if f != "brand_api"
                && ["/.well-known", "/internal", "/branding"]
                    .iter()
                    .any(|x| p.starts_with(x))
            {
                continue;
            }
            all.insert((m, plain(&format!("/operator/v1{p}"))));
        }
    }
    for f in [
        "api.rs",
        "import.rs",
        "reimport.rs",
        "calls.rs",
        "context_api.rs",
        "lint_api.rs",
        "hosted/builder_api.rs",
    ] {
        for (m, p) in routes(&source(f)) {
            // Improve with Claude is self-hosted only.
            if p.ends_with("/improve") || p == "/{*rest}" {
                continue;
            }
            all.insert((m, plain(&format!("/operator/v1/tenants/{{t}}/api{p}"))));
        }
    }
    all
}

/// Every documented operation: method, path and entry.
fn operations(doc: &Value) -> Vec<(String, String, &Value)> {
    doc["paths"]
        .as_object()
        .unwrap()
        .iter()
        .flat_map(|(p, item)| {
            METHODS
                .iter()
                .filter_map(move |m| item.get(*m).map(|o| (m.to_string(), p.clone(), o)))
        })
        .collect()
}

fn scopes(op: &Value) -> Vec<&str> {
    match &op["x-scope"] {
        Value::String(s) => vec![s],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    }
}

fn resolve<'a>(doc: &'a Value, v: &'a Value) -> &'a Value {
    match v["$ref"].as_str() {
        Some(r) => doc
            .pointer(r.trim_start_matches('#'))
            .unwrap_or_else(|| panic!("{r} doesn't exist")),
        None => v,
    }
}

#[test]
fn errors_document_their_reference() {
    let doc = doc();
    let error = "/components/responses/Error/content/application~1json/schema/properties/error";
    let reference = doc.pointer(&format!("{error}/properties/reference"));
    assert_eq!(reference.unwrap()["type"], "string");
}

#[test]
fn documents_exactly_the_served_routes() {
    let doc = doc();
    let documented: BTreeSet<_> = operations(&doc)
        .into_iter()
        .map(|(m, p, _)| (m, plain(&p)))
        .collect();
    let served = served();
    assert!(
        served.len() >= 110,
        "read only {} routes from the source",
        served.len()
    );
    let missing: Vec<_> = served.difference(&documented).collect();
    let extra: Vec<_> = documented.difference(&served).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "not documented: {missing:#?}\ndocumented but not served: {extra:#?}"
    );
}

#[test]
fn every_operation_is_complete() {
    let doc = doc();
    let mut bad = Vec::new();
    let mut ids = BTreeSet::new();
    let text = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    for (m, p, op) in operations(&doc) {
        let mut fail = |what: String| bad.push(format!("{m} {p}: {what}"));
        for k in ["operationId", "summary", "description"] {
            if !text(&op[k]) {
                fail(format!("no {k}"));
            }
        }
        if !ids.insert(op["operationId"].as_str().unwrap_or_default().to_owned()) {
            fail("operationId is used twice".into());
        }
        let level = op["x-level"].as_str().unwrap_or_default();
        let group = if ["project", "home"].contains(&level) {
            "project"
        } else {
            "tenant"
        };
        let tag = op["tags"][0].as_str().unwrap_or_default();
        if !["install", "home", "tenant", "project"].contains(&level) {
            fail(format!("x-level is {level:?}"));
        }
        if !CATEGORIES
            .iter()
            .any(|(g, c)| *g == group && c.contains(&tag))
        {
            fail(format!("category {tag:?} isn't one of the {group} ones"));
        }
        if scopes(op).is_empty() && !p.ends_with("/whoami") && !p.ends_with("/openapi.json") {
            fail("no x-scope".into());
        }
        let params: Vec<&Value> = op["parameters"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| resolve(&doc, x))
            .collect();
        for x in &params {
            if !text(&x["description"]) {
                fail(format!("parameter {} has no description", x["name"]));
            }
        }
        for name in p
            .split('/')
            .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
        {
            if !params
                .iter()
                .any(|x| x["in"] == "path" && x["name"] == name && x["required"] == true)
            {
                fail(format!("path parameter {name} is missing"));
            }
        }
        if let Some(body) = op.get("requestBody") {
            for (ct, c) in body["content"].as_object().into_iter().flatten() {
                if c.get("schema").is_none() {
                    fail(format!("the {ct} body has no schema"));
                }
                if ct == "application/json" && c.get("example").is_none() {
                    fail("the body has no example".into());
                }
            }
        }
        let ok: Vec<_> = op["responses"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(s, _)| s.starts_with('2'))
            .collect();
        if ok.is_empty() {
            fail("no success response".into());
        }
        for (status, r) in ok {
            if !text(&r["description"]) {
                fail(format!("{status} has no description"));
            }
            match r.get("content") {
                None if status != "204" => fail(format!("{status} has no content")),
                Some(content) => {
                    for (ct, c) in content.as_object().into_iter().flatten() {
                        if c.get("schema").is_none() || c.get("example").is_none() {
                            fail(format!("{status} {ct} needs a schema and an example"));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} problems:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

/// Checks `v` against the parts of JSON Schema the description uses.
fn check(doc: &Value, schema: &Value, v: &Value, at: &str, bad: &mut Vec<String>) {
    let schema = resolve(doc, schema);
    for s in schema["allOf"].as_array().into_iter().flatten() {
        // Each part knows only some of the fields.
        let mut part = resolve(doc, s).clone();
        part["additionalProperties"] = Value::Bool(true);
        check(doc, &part, v, at, bad);
    }
    let types: Vec<&str> = match &schema["type"] {
        Value::String(s) => vec![s],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    };
    let fits = |t: &str| match t {
        "string" => v.is_string(),
        "integer" => v.is_i64() || v.is_u64(),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        "null" => v.is_null(),
        other => panic!("{at}: unknown type {other}"),
    };
    if !types.is_empty() && !types.iter().any(|t| fits(t)) {
        bad.push(format!("{at}: {v} isn't {types:?}"));
        return;
    }
    if let Some(e) = schema["enum"].as_array() {
        if !e.contains(v) {
            bad.push(format!("{at}: {v} isn't one of {e:?}"));
        }
    }
    if let Some(items) = v.as_array() {
        for (i, x) in items.iter().enumerate() {
            check(doc, &schema["items"], x, &format!("{at}[{i}]"), bad);
        }
    }
    let Some(obj) = v.as_object() else { return };
    for k in schema["required"].as_array().into_iter().flatten() {
        if !obj.contains_key(k.as_str().unwrap()) {
            bad.push(format!("{at}: {k} is missing"));
        }
    }
    if let Some(props) = schema["properties"].as_object() {
        for (k, x) in obj {
            match props.get(k) {
                Some(s) => check(doc, s, x, &format!("{at}.{k}"), bad),
                None if schema.get("additionalProperties").is_none() => {
                    bad.push(format!("{at}: {k} isn't in the schema"));
                }
                None => {}
            }
        }
    }
}

#[test]
fn examples_match_their_schemas() {
    let doc = doc();
    let mut bad = Vec::new();
    let mut seen = 0;
    for (m, p, op) in operations(&doc) {
        let bodies = [&op["requestBody"]].into_iter().chain(
            op["responses"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|x| x.1),
        );
        for b in bodies {
            for c in b["content"].as_object().into_iter().flatten().map(|x| x.1) {
                if let Some(example) = c.get("example") {
                    seen += 1;
                    check(&doc, &c["schema"], example, &format!("{m} {p}"), &mut bad);
                }
            }
        }
    }
    assert!(seen > 100, "only {seen} examples");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn scopes_exist() {
    let doc = doc();
    for (m, p, op) in operations(&doc) {
        for s in scopes(op) {
            assert!(OPERATOR_SCOPES.contains(&s), "{m} {p}: {s:?}");
        }
    }
    let body = &doc["paths"]["/operator/v1/tokens"]["post"]["requestBody"]["content"];
    let schema = &body["application/json"]["schema"];
    let listed: Vec<&str> = schema["properties"]["scopes"]["items"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    assert_eq!(listed, OPERATOR_SCOPES);
}

#[test]
fn examples_hold_no_real_credentials() {
    fn walk(v: &Value, bad: &mut Vec<String>) {
        match v {
            Value::String(s) => {
                for prefix in ["mcpop_", "mcpf_", "whsec_", "token="] {
                    for (i, _) in s.match_indices(prefix) {
                        // A real one is long; a shown prefix is short.
                        let rest: String = s[i + prefix.len()..]
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric())
                            .collect();
                        if rest.len() > 12 {
                            bad.push(s.clone());
                        }
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, bad)),
            Value::Object(o) => o.values().for_each(|x| walk(x, bad)),
            _ => {}
        }
    }
    let mut bad = Vec::new();
    walk(&doc(), &mut bad);
    assert!(bad.is_empty(), "{bad:#?}");
}
