use std::collections::BTreeMap;

use super::*;

const BASE: &str = r#"version: 2
variables:
  api: { type: url, default: "https://api.op.com" }
  region: { type: enum, values: [us, eu], default: us }
secrets:
  key: { description: "Your API key" }
auth_configs:
- name: op
  kind: { type: bearer }
  secret_ref: "{{secret.key}}"
tools:
- name: list_items
  description: List items
  auth: op
  kind:
    type: http
    method: GET
    base_url: "{{var.api}}/v1"
    path_template: /items
    params:
    - { name: region, location: query, fixed_value: "{{var.region}}" }
"#;

fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn with(replace: &str, by: &str) -> String {
    assert!(BASE.contains(replace), "{replace}");
    BASE.replacen(replace, by, 1)
}

#[test]
fn renders_vars_and_secret_slots() {
    let doc = parse_template(BASE).unwrap();
    let v = check_vars(&doc, &vars(&[("region", "eu")])).unwrap();
    assert_eq!(v["api"], "https://api.op.com");
    let b = render(&doc, &v).unwrap();
    let ToolKind::Http(h) = &b.tools[0].input.kind else {
        panic!()
    };
    assert_eq!(h.base_url, "https://api.op.com/v1");
    assert_eq!(h.params[0].fixed_value, Some(serde_json::json!("eu")));
    assert_eq!(b.auth_configs[0].secret_ref.as_str(), "sealed:key");
}

#[test]
fn placeholders_only_in_allowed_fields() {
    for (replace, by, path) in [
        (
            "description: List items",
            "description: \"Use {{var.api}}\"",
            "tools[0].description",
        ),
        (
            "name: list_items",
            "name: \"{{var.region}}\"",
            "tools[0].name",
        ),
        (
            "path_template: /items",
            "path_template: \"/{{var.region}}\"",
            "tools[0].kind.path_template",
        ),
        (
            "description: List items",
            "description: \"{{ secret.key }}\"",
            "tools[0].description",
        ),
    ] {
        let e = parse_template(&with(replace, by)).unwrap_err();
        assert!(e.has(path), "{by}: {e}");
    }
    // Spaces inside an otherwise allowed placeholder are an unknown form.
    let e = parse_template(&with("{{var.api}}/v1", "{{ var.api }}/v1")).unwrap_err();
    assert!(e.has("tools[0].kind.base_url"), "{e}");
    // Prompts keep their own {{argument}} syntax, but not template placeholders.
    let ok = format!(
        "{BASE}prompts:\n- name: p\n  template: \"Hi {{{{who}}}}\"\n  arguments: [{{name: who}}]\n"
    );
    parse_template(&ok).unwrap();
    let bad = format!("{BASE}prompts:\n- name: p\n  template: \"Hi {{{{var.api}}}}\"\n");
    assert!(parse_template(&bad).unwrap_err().has("prompts[0].template"));
}

#[test]
fn variable_values_cant_inject() {
    let doc = parse_template(BASE).unwrap();
    for bad in [
        "https://a.com@evil.com",
        "javascript:alert(1)",
        "ftp://a.com",
        "https://a.com/{{secret.key}}",
        "https://a.com/\nx",
        "not a url",
    ] {
        assert!(check_vars(&doc, &vars(&[("api", bad)])).is_err(), "{bad}");
    }
    assert!(check_vars(&doc, &vars(&[("region", "mars")])).is_err());
    assert!(check_vars(&doc, &vars(&[("nope", "x")])).is_err());
}

#[test]
fn undeclared_and_unused_are_errors() {
    let e = parse_template(&with("{{var.api}}/v1", "{{var.nope}}/v1")).unwrap_err();
    assert!(e.has("tools[0].kind.base_url"), "{e}");
    let e = parse_template(&with(
        "secret_ref: \"{{secret.key}}\"",
        "secret_ref: \"env:KEY\"",
    ))
    .unwrap_err();
    assert!(e.has("auth_configs[0].secret_ref"), "{e}");
    let e = parse_template(&with(
        "  key: { description: \"Your API key\" }",
        "  key: {}\n  spare: {}",
    ))
    .unwrap_err();
    assert!(e.has("secrets.spare"), "{e}");
    let e = parse_template(&BASE.replacen("version: 2", "version: 1", 1)).unwrap_err();
    assert!(e.has("version"), "{e}");
}

#[test]
fn overridable_rules() {
    let doc = parse_template(BASE).unwrap();
    let kind = &render(&doc, &check_vars(&doc, &vars(&[])).unwrap())
        .unwrap()
        .tools[0]
        .input
        .kind;
    let set = tool_overridable(&doc, "list_items", kind);
    assert_eq!(
        set.into_iter().collect::<Vec<_>>(),
        [
            "description",
            "enabled",
            "require_approval",
            "response_shape",
            "tags"
        ]
    );
    let e = parse_template(&format!("overridable: [kind.base_url]\n{BASE}")).unwrap_err();
    assert!(e.has("overridable"), "{e}");
    let e = parse_template(&with(
        "  auth: op\n",
        "  auth: op\n  overridable: [kind.auth_ref]\n",
    ))
    .unwrap_err();
    assert!(e.has("tools[0].overridable"), "{e}");
    let doc = parse_template(&with(
        "  auth: op\n",
        "  auth: op\n  key: items\n  overridable: [description, kind.timeout_ms]\n",
    ))
    .unwrap();
    assert_eq!(
        tool_overridable(&doc, "items", kind)
            .into_iter()
            .collect::<Vec<_>>(),
        ["description", "kind.timeout_ms"]
    );
}

#[test]
fn hosting_guide_example_parses() {
    let guide = include_str!("../../../../deploy/README.md");
    let start = guide
        .find("```yaml\nversion: 2")
        .expect("example in deploy/README.md")
        + 8;
    let end = start + guide[start..].find("```").unwrap();
    let doc = parse_template(&guide[start..end]).unwrap();
    let v = check_vars(&doc, &vars(&[("api", "https://acme.example.com")])).unwrap();
    let b = render(&doc, &v).unwrap();
    assert_eq!(b.tools[0].key.as_deref(), Some("list"));
}

const PROJECT: &str = r#"version: 1
project: { name: GH, slug: gh }
auth_configs:
- name: gh
  kind: { type: bearer }
  secret_ref: "sealed:GH_TOKEN"
tools:
- name: list_repos
  description: List repos
  auth: gh
  kind: { type: http, method: GET, base_url: "https://api.github.com", path_template: /user/repos }
"#;

#[test]
fn template_from_bundle_turns_sealed_into_slots() {
    let out = template_from_bundle(PROJECT).unwrap();
    assert!(out.contains("{{secret.GH_TOKEN}}"), "{out}");
    assert!(!out.contains("sealed:"), "{out}");
    let doc = parse_template(&out).unwrap();
    assert!(doc.secrets["GH_TOKEN"].required);
}

#[test]
fn template_without_secrets() {
    let plain = PROJECT
        .replace(
            "auth_configs:\n- name: gh\n  kind: { type: bearer }\n  secret_ref: \"sealed:GH_TOKEN\"\n",
            "",
        )
        .replace("  auth: gh\n", "");
    assert!(!plain.contains("sealed"), "{plain}");
    let out = template_from_bundle(&plain).unwrap();
    assert!(!out.contains("secrets"), "{out}");
    let doc = parse_template(&out).unwrap();
    assert!(doc.secrets.is_empty());
}
