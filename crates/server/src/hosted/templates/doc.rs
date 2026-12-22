//! Template documents (bundle files with variables, secrets and an override
//! policy): parsing, publish validation and rendering.
//!
//! Placeholders are `{{var.NAME}}` and `{{secret.NAME}}`. They're allowed
//! only where a value decides *where* a call goes or *which* secret it uses,
//! never in text an agent reads (names, descriptions, SQL, prompts), so a
//! variable can't become an injection channel:
//! - `{{var.…}}` in `tools[].kind.base_url`, `tools[].kind.endpoint`,
//!   `tools[].kind.params[].fixed_value` and an auth config's `token_url`,
//!   `audience` and `username`;
//! - `{{secret.…}}` as the whole of an auth config's `secret_ref` or a
//!   connection's `dsn_ref`, rendered as `sealed:NAME` (a per-tenant slot).

use std::collections::{BTreeMap, BTreeSet};

use forge_core::{ToolKind, ValidationErrors, OVERRIDABLE_FIELDS};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bundle::{parse_bundle, Bundle};

/// Fields an instance may change unless the template says otherwise.
pub const DEFAULT_OVERRIDABLE: [&str; 5] = [
    "enabled",
    "description",
    "tags",
    "response_shape",
    "require_approval",
];

/// Never overridable: they keep the operator's egress and auth true.
pub const NEVER_OVERRIDABLE: [&str; 4] = [
    "kind.base_url",
    "kind.auth_ref",
    "kind.path_template",
    "kind.params",
];

/// The only fields a non-HTTP tool may make overridable.
const TOP_LEVEL: [&str; 6] = [
    "name",
    "description",
    "enabled",
    "tags",
    "response_shape",
    "require_approval",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VarType {
    Url,
    String,
    Enum,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VarDecl {
    #[serde(rename = "type")]
    pub kind: VarType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Whether the tenant may set it (Phase 3); the operator always may.
    #[serde(default)]
    pub tenant_editable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretSlot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "yes")]
    pub required: bool,
}

fn yes() -> bool {
    true
}

/// A validated template document.
#[derive(Debug, Clone)]
pub struct TemplateDoc {
    pub variables: BTreeMap<String, VarDecl>,
    pub secrets: BTreeMap<String, SecretSlot>,
    /// Global overridable fields.
    pub overridable: Vec<String>,
    /// Per-tool overridable fields, by tool key.
    pub tool_overridable: BTreeMap<String, Vec<String>>,
    /// The bundle part, placeholders intact.
    raw: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Allow {
    None,
    Var,
    Secret,
}

#[derive(Clone)]
enum Seg {
    Key(String),
    Idx(usize),
}

fn path_str(path: &[Seg]) -> String {
    let mut s = String::new();
    for seg in path {
        match seg {
            Seg::Key(k) => {
                if !s.is_empty() {
                    s.push('.');
                }
                s.push_str(k);
            }
            Seg::Idx(i) => s.push_str(&format!("[{i}]")),
        }
    }
    s
}

fn allowed(path: &[Seg]) -> Allow {
    let keys: Vec<Option<&str>> = path
        .iter()
        .map(|s| match s {
            Seg::Key(k) => Some(k.as_str()),
            Seg::Idx(_) => None,
        })
        .collect();
    match keys.as_slice() {
        [Some("tools"), None, Some("kind"), Some("base_url" | "endpoint")] => Allow::Var,
        [Some("tools"), None, Some("kind"), Some("params"), None, Some("fixed_value")] => {
            Allow::Var
        }
        [Some("auth_configs"), None, Some("kind"), Some("token_url" | "audience" | "username")] => {
            Allow::Var
        }
        [Some("auth_configs"), None, Some("secret_ref")] => Allow::Secret,
        [Some("db_connections"), None, Some("dsn_ref")] => Allow::Secret,
        _ => Allow::None,
    }
}

fn valid_name(n: &str) -> bool {
    (1..=64).contains(&n.len())
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// A `{{…}}` occurrence: byte range and inner text.
fn placeholders(s: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = s[from..].find("{{").map(|i| i + from) {
        let Some(end) = s[start + 2..].find("}}").map(|i| i + start + 2) else {
            break;
        };
        out.push((start, end + 2, &s[start + 2..end]));
        from = end + 2;
    }
    out
}

/// `var.NAME` / `secret.NAME`, exactly.
fn strict(inner: &str) -> Option<(&str, &str)> {
    let (kind, name) = inner.split_once('.')?;
    (matches!(kind, "var" | "secret") && valid_name(name)).then_some((kind, name))
}

/// Looks like a template placeholder, however spaced.
fn looks_like_placeholder(inner: &str) -> bool {
    let squeezed: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
    squeezed.starts_with("var.") || squeezed.starts_with("secret.")
}

fn walk(v: &Value, path: &mut Vec<Seg>, f: &mut dyn FnMut(&[Seg], &str)) {
    match v {
        Value::String(s) => f(path, s),
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                path.push(Seg::Idx(i));
                walk(x, path, f);
                path.pop();
            }
        }
        Value::Object(o) => {
            for (k, x) in o {
                path.push(Seg::Key(k.clone()));
                walk(x, path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

fn walk_mut(v: &mut Value, path: &mut Vec<Seg>, f: &mut dyn FnMut(&[Seg], &mut String)) {
    match v {
        Value::String(s) => f(path, s),
        Value::Array(a) => {
            for (i, x) in a.iter_mut().enumerate() {
                path.push(Seg::Idx(i));
                walk_mut(x, path, f);
                path.pop();
            }
        }
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                path.push(Seg::Key(k.clone()));
                walk_mut(x, path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

fn take<T: serde::de::DeserializeOwned + Default>(
    obj: &mut serde_json::Map<String, Value>,
    key: &str,
    errs: &mut ValidationErrors,
) -> T {
    match obj.remove(key) {
        None | Some(Value::Null) => T::default(),
        Some(v) => serde_json::from_value(v).unwrap_or_else(|e| {
            errs.push(key, e.to_string());
            T::default()
        }),
    }
}

fn check_field_list(
    list: &[String],
    path: &str,
    top_level_only: bool,
    errs: &mut ValidationErrors,
) {
    for f in list {
        if !OVERRIDABLE_FIELDS.contains(&f.as_str()) {
            errs.push(path, format!("`{f}` isn't a field that can be overridden"));
        } else if NEVER_OVERRIDABLE.contains(&f.as_str()) {
            errs.push(path, format!("`{f}` is always set by the template"));
        } else if top_level_only && !TOP_LEVEL.contains(&f.as_str()) {
            errs.push(path, format!("`{f}` can only be overridden on HTTP tools"));
        }
    }
}

/// A value for `decl`, or why it isn't one.
fn check_value(decl: &VarDecl, value: &str) -> Result<(), String> {
    if value.contains("{{") || value.contains("}}") || value.contains(['\r', '\n']) {
        return Err("may not contain `{{`, `}}` or line breaks".into());
    }
    match decl.kind {
        VarType::String => Ok(()),
        VarType::Enum if decl.values.iter().any(|v| v == value) => Ok(()),
        VarType::Enum => Err(format!("must be one of {}", decl.values.join(", "))),
        VarType::Url => {
            let u = reqwest::Url::parse(value).map_err(|_| "must be a URL".to_owned())?;
            if !matches!(u.scheme(), "http" | "https") {
                return Err("must be an http:// or https:// URL".into());
            }
            if u.host_str().is_none_or(str::is_empty) {
                return Err("must name a host".into());
            }
            if !u.username().is_empty() || u.password().is_some() {
                return Err("may not contain a user name or password".into());
            }
            Ok(())
        }
    }
}

fn sample(decl: &VarDecl) -> String {
    decl.default.clone().unwrap_or_else(|| match decl.kind {
        VarType::Url => "https://example.com".into(),
        VarType::Enum => decl.values.first().cloned().unwrap_or_default(),
        VarType::String => "x".into(),
    })
}

/// Parses and validates a template document (the checks a draft must pass).
/// A template document from a project's exported bundle: each whole-field
/// `secret_ref` / `dsn_ref` of `sealed:NAME` becomes the required slot
/// `{{secret.NAME}}`. The result passes [`parse_template`].
pub fn template_from_bundle(bundle_yaml: &str) -> Result<String, ValidationErrors> {
    let v: Value = serde_yaml_ng::from_str(bundle_yaml).map_err(|e| {
        ValidationErrors::single("content", format!("not a valid bundle file: {e}"))
    })?;
    let v = template_value(v)?;
    let out = serde_yaml_ng::to_string(&v)
        .map_err(|e| ValidationErrors::single("content", format!("writing the template: {e}")))?;
    parse_template(&out)?;
    Ok(out)
}

pub(crate) fn template_value(mut v: Value) -> Result<Value, ValidationErrors> {
    let Some(obj) = v.as_object_mut() else {
        return Err(ValidationErrors::single("content", "must be a mapping"));
    };
    let mut slots = serde_json::Map::new();
    for (list, field) in [
        ("auth_configs", "secret_ref"),
        ("db_connections", "dsn_ref"),
    ] {
        let Some(items) = obj.get_mut(list).and_then(Value::as_array_mut) else {
            continue;
        };
        for item in items {
            let Some(r) = item.get_mut(field) else {
                continue;
            };
            let name = r.as_str().and_then(|s| s.strip_prefix("sealed:"));
            if let Some(name) = name.map(str::to_owned) {
                *r = Value::String(format!("{{{{secret.{name}}}}}"));
                slots.insert(name, serde_json::json!({ "required": true }));
            }
        }
    }
    obj.insert("version".into(), Value::from(2));
    // The project section names the source project, not each instance.
    obj.remove("project");
    if !slots.is_empty() {
        obj.insert("secrets".into(), Value::Object(slots));
    }
    Ok(v)
}

pub fn parse_template(text: &str) -> Result<TemplateDoc, ValidationErrors> {
    let mut raw: Value = serde_yaml_ng::from_str(text).map_err(|e| {
        ValidationErrors::single("content", format!("not a valid template file: {e}"))
    })?;
    let Some(obj) = raw.as_object_mut() else {
        return Err(ValidationErrors::single("content", "must be a mapping"));
    };
    let mut errs = ValidationErrors::default();
    if obj.get("version").and_then(Value::as_u64) != Some(2) {
        errs.push("version", "templates are `version: 2` files");
    }
    let variables: BTreeMap<String, VarDecl> = take(obj, "variables", &mut errs);
    let secrets: BTreeMap<String, SecretSlot> = take(obj, "secrets", &mut errs);
    let overridable: Option<Vec<String>> = take(obj, "overridable", &mut errs);
    let overridable = overridable.unwrap_or_else(|| {
        DEFAULT_OVERRIDABLE
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    });
    check_field_list(&overridable, "overridable", false, &mut errs);

    for (name, d) in &variables {
        let path = format!("variables.{name}");
        if !valid_name(name) {
            errs.push(&path, "names are 1–64 letters, digits, `_`, `.` or `-`");
        }
        if d.kind == VarType::Enum && d.values.is_empty() {
            errs.push(&path, "an enum needs `values`");
        }
        if d.kind != VarType::Enum && !d.values.is_empty() {
            errs.push(&path, "only enums have `values`");
        }
        if let Some(def) = &d.default {
            if let Err(m) = check_value(d, def) {
                errs.push(format!("{path}.default"), m);
            }
        }
    }
    for name in secrets.keys() {
        if !valid_name(name) {
            errs.push(
                format!("secrets.{name}"),
                "names are 1–64 letters, digits, `_`, `.` or `-`",
            );
        }
    }

    let mut used_secrets = BTreeSet::new();
    walk(&raw, &mut Vec::new(), &mut |path, s| {
        let at = path_str(path);
        match allowed(path) {
            Allow::None => {
                if placeholders(s)
                    .iter()
                    .any(|(_, _, i)| looks_like_placeholder(i))
                {
                    errs.push(&at, "template placeholders aren't allowed here");
                }
            }
            Allow::Secret => match placeholders(s).as_slice() {
                [(0, end, inner)] if *end == s.len() => match strict(inner) {
                    Some(("secret", name)) if secrets.contains_key(name) => {
                        used_secrets.insert(name.to_owned());
                    }
                    Some(("secret", name)) => errs.push(
                        &at,
                        format!("secret `{name}` isn't declared under `secrets`"),
                    ),
                    _ => errs.push(&at, "must be `{{secret.NAME}}`"),
                },
                _ => errs.push(
                    &at,
                    "must be `{{secret.NAME}}` with a secret declared under `secrets`",
                ),
            },
            Allow::Var => {
                for (_, _, inner) in placeholders(s) {
                    match strict(inner) {
                        Some(("var", name)) if variables.contains_key(name) => {}
                        Some(("var", name)) => errs.push(
                            &at,
                            format!("variable `{name}` isn't declared under `variables`"),
                        ),
                        Some(_) => errs.push(
                            &at,
                            "secrets can only be used as a whole secret_ref or dsn_ref",
                        ),
                        None => errs.push(
                            &at,
                            format!(
                                "unknown placeholder `{{{{{inner}}}}}`; use `{{{{var.NAME}}}}`"
                            ),
                        ),
                    }
                }
            }
        }
    });
    for name in secrets.keys().filter(|n| !used_secrets.contains(*n)) {
        errs.push(format!("secrets.{name}"), "declared but never used");
    }

    let mut tool_overridable = BTreeMap::new();
    let mut keys = BTreeSet::new();
    if let Some(tools) = raw.get("tools").and_then(Value::as_array) {
        for (i, t) in tools.iter().enumerate() {
            let key = t
                .get("key")
                .and_then(Value::as_str)
                .or_else(|| t.get("name").and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned();
            if !keys.insert(key.clone()) {
                errs.push(
                    format!("tools[{i}].key"),
                    format!("key `{key}` is used twice"),
                );
            }
            if let Some(list) = t.get("overridable") {
                let list: Vec<String> = serde_json::from_value(list.clone()).unwrap_or_default();
                let http = t.pointer("/kind/type").and_then(Value::as_str) == Some("http");
                check_field_list(&list, &format!("tools[{i}].overridable"), !http, &mut errs);
                tool_overridable.insert(key, list);
            }
        }
    }
    errs.into_result()?;

    let doc = TemplateDoc {
        variables,
        secrets,
        overridable,
        tool_overridable,
        raw,
    };
    // The bundle must parse once filled in.
    let samples = doc
        .variables
        .iter()
        .map(|(k, d)| (k.clone(), sample(d)))
        .collect();
    render(&doc, &samples)?;
    Ok(doc)
}

/// The variables to render with: `given` plus defaults, all checked.
pub fn check_vars(
    doc: &TemplateDoc,
    given: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, ValidationErrors> {
    let mut errs = ValidationErrors::default();
    for name in given.keys().filter(|n| !doc.variables.contains_key(*n)) {
        errs.push(
            format!("variables.{name}"),
            "the template has no such variable",
        );
    }
    let mut out = BTreeMap::new();
    for (name, d) in &doc.variables {
        let path = format!("variables.{name}");
        match given.get(name).or(d.default.as_ref()) {
            None => errs.push(&path, format!("variable {name} needs a value")),
            Some(v) => match check_value(d, v) {
                Ok(()) => {
                    out.insert(name.clone(), v.clone());
                }
                Err(m) => errs.push(&path, m),
            },
        }
    }
    errs.into_result()?;
    Ok(out)
}

/// Fills the placeholders in (one pass; values are never re-read) and
/// parses the result as a bundle.
pub fn render(
    doc: &TemplateDoc,
    vars: &BTreeMap<String, String>,
) -> Result<Bundle, ValidationErrors> {
    let mut raw = doc.raw.clone();
    let mut errs = ValidationErrors::default();
    walk_mut(&mut raw, &mut Vec::new(), &mut |path, s| {
        if allowed(path) == Allow::None {
            return;
        }
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for (start, end, inner) in placeholders(s) {
            out.push_str(&s[last..start]);
            match strict(inner) {
                Some(("secret", name)) => out.push_str(&format!("sealed:{name}")),
                Some((_, name)) => match vars.get(name) {
                    Some(v) => out.push_str(v),
                    None => errs.push(path_str(path), format!("variable {name} needs a value")),
                },
                None => out.push_str(&s[start..end]),
            }
            last = end;
        }
        out.push_str(&s[last..]);
        *s = out;
    });
    errs.into_result()?;
    let text = serde_json::to_string(&raw).expect("JSON serializes");
    parse_bundle(&text)
}

/// The fields an instance may change on tool `key`.
pub fn tool_overridable(doc: &TemplateDoc, key: &str, kind: &ToolKind) -> BTreeSet<String> {
    let list = doc.tool_overridable.get(key).unwrap_or(&doc.overridable);
    let http = matches!(kind, ToolKind::Http(_));
    list.iter()
        .filter(|f| http || TOP_LEVEL.contains(&f.as_str()))
        .filter(|f| !NEVER_OVERRIDABLE.contains(&f.as_str()))
        .cloned()
        .collect()
}

#[cfg(test)]
#[path = "../../../tests/unit/template_doc.rs"]
mod tests;
