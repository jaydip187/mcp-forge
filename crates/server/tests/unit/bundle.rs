use super::*;

#[test]
fn rejects_raw_secrets_and_bad_versions() {
    let raw = "version: 1\nauth_configs:\n- name: gh\n  kind: {type: bearer}\n  secret_ref: ghp_supersecret\n";
    let e = parse_bundle(raw).unwrap_err();
    assert!(e.to_string().contains("not a raw secret"), "{e}");
    assert!(parse_bundle("version: 9\n").unwrap_err().has("version"));
    assert!(parse_bundle("not: [valid").unwrap_err().has("content"));
}

#[test]
fn tool_auth_by_name() {
    let b = parse_bundle(
            "version: 1\ntools:\n- name: t\n  auth: gh\n  kind: {type: http, method: GET, base_url: 'https://x.io', path_template: /}\n",
        )
        .unwrap();
    assert_eq!(b.tools[0].auth.as_deref(), Some("gh"));
    assert!(b.tools[0].input.enabled, "defaults apply");
    let e = parse_bundle(
            "version: 1\ntools:\n- name: t\n  kind: {type: http, method: GET, base_url: 'https://x.io', path_template: /, auth_ref: 00000000-0000-0000-0000-000000000000}\n",
        )
        .unwrap_err();
    assert!(e.has("tools[0].kind.auth_ref"));
}

#[test]
fn nosql_tool_connection_by_name() {
    let b = parse_bundle(
        "version: 1\ntools:\n- name: t\n  description: Find\n  connection: docs\n  kind: {type: nosql, operation: find, target: products}\n",
    )
    .unwrap();
    assert_eq!(b.tools[0].connection.as_deref(), Some("docs"));
}

#[test]
fn v2_reads_resources_prompts_and_keys() {
    let b = parse_bundle(
        "version: 2
resources:
- name: guide
  content: '# Be brief'
prompts:
- name: greet
  template: 'Hi {{who}}'
  arguments: [{name: who, required: true}]
tools:
- name: list_items
  key: list
  overridable: [description]
  kind: {type: http, method: GET, base_url: 'https://x.io', path_template: /}
",
    )
    .unwrap();
    assert_eq!(b.resources[0].name, "guide");
    assert_eq!(b.prompts[0].template, "Hi {{who}}");
    assert_eq!(b.tools[0].key.as_deref(), Some("list"));
    assert_eq!(
        b.tools[0].overridable.as_deref(),
        Some(&["description".to_owned()][..])
    );
}

#[test]
fn v1_rejects_v2_fields() {
    let e = parse_bundle("version: 1\nresources:\n- name: g\n  content: x\n").unwrap_err();
    assert!(e.has("resources"), "{e}");
    let e = parse_bundle(
        "version: 1\ntools:\n- name: t\n  key: k\n  kind: {type: http, method: GET, base_url: 'https://x.io', path_template: /}\n",
    )
    .unwrap_err();
    assert!(e.has("tools[0].key"), "{e}");
}

#[test]
fn plain_bundle_rejects_template_sections() {
    for section in ["variables", "secrets", "overridable"] {
        let e = parse_bundle(&format!("version: 2\n{section}: {{}}\n")).unwrap_err();
        assert!(e.has(section), "{section}: {e}");
    }
}
