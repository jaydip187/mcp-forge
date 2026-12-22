//! `tools.yaml`: a project's auth configs, DB connections and tools as one
//! portable file.
//!
//! Auth configs and connections carry only secret *references*
//! (`env:`/`keyring:`); a raw value fails to parse, both on export and on
//! import. Tools point at them by name (`auth: github`, `connection: shop`),
//! not by id, so files move between machines. Imported tools become manual
//! tools.

use std::collections::HashMap;

use forge_core::{
    AuthConfigInput, DbConnectionInput, PromptInput, ResourceInput, ToolInput, ToolKind,
    ValidationErrors,
};
use forge_store::{managed_projects::Definitions, BundleTool, StoreError, TenantStore};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

/// The newest file version this build reads and writes. Version 1 files
/// (no resources or prompts) are still read, and still written when a
/// project has neither.
pub const BUNDLE_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleProject {
    pub name: String,
    pub slug: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct BundleFile {
    version: u32,
    #[serde(default)]
    project: Option<BundleProject>,
    #[serde(default)]
    auth_configs: Vec<AuthConfigInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    db_connections: Vec<DbConnectionInput>,
    #[serde(default)]
    tools: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resources: Vec<ResourceInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    prompts: Vec<PromptInput>,
    /// Template sections: refused in a plain bundle.
    #[serde(default, skip_serializing)]
    variables: Option<Value>,
    #[serde(default, skip_serializing)]
    secrets: Option<Value>,
    #[serde(default, skip_serializing)]
    overridable: Option<Value>,
}

/// A parsed, validated-for-shape bundle.
#[derive(Debug)]
pub struct Bundle {
    pub project: Option<BundleProject>,
    pub auth_configs: Vec<AuthConfigInput>,
    pub db_connections: Vec<DbConnectionInput>,
    /// Each tool with the names of its auth config / connection.
    pub tools: Vec<BundleTool>,
    pub resources: Vec<ResourceInput>,
    pub prompts: Vec<PromptInput>,
}

/// Serializes a project to YAML.
pub async fn export_project(store: &TenantStore, project_id: Uuid) -> Result<String, StoreError> {
    let project = store.get_project(project_id).await?;
    let definitions = Definitions {
        auths: store.list_auth_configs(project_id).await?,
        conns: store.list_connections(project_id).await?,
        tools: store.list_tools(project_id).await?,
        resources: store.list_resources(project_id).await?,
        prompts: store.list_prompts(project_id).await?,
    };
    let file = bundle_file(
        Some(BundleProject {
            name: project.name,
            slug: project.slug,
        }),
        definitions,
    )?;
    let yaml = serde_yaml_ng::to_string(&file).expect("bundle serializes");
    Ok(format!(
        "# mcp-forge tools export. Secrets are references (env:NAME / keyring:NAME), never values.\n{yaml}"
    ))
}

/// A managed release has no project identity, and uses immutable tool IDs.
pub(crate) fn managed_bundle(definitions: Definitions) -> Result<Value, StoreError> {
    let mut file =
        serde_json::to_value(bundle_file(None, definitions)?).expect("bundle serializes");
    file.sort_all_objects();
    Ok(file)
}

fn bundle_file(
    project: Option<BundleProject>,
    definitions: Definitions,
) -> Result<BundleFile, StoreError> {
    let Definitions {
        auths,
        conns,
        tools,
        resources,
        prompts,
    } = definitions;
    let names: HashMap<Uuid, String> = auths.iter().map(|a| (a.id, a.name.clone())).collect();
    let conn_names: HashMap<Uuid, String> = conns.iter().map(|c| (c.id, c.name.clone())).collect();
    let tools = tools
        .into_iter()
        .map(|t| {
            let auth = t.kind.auth_ref().and_then(|id| names.get(&id).cloned());
            let conn = t
                .kind
                .connection_ref()
                .and_then(|id| conn_names.get(&id).cloned());
            let mut v = serde_json::to_value(t.input()).expect("IR serializes");
            tidy(&mut v);
            let obj = v.as_object_mut().expect("tool is an object");
            if project.is_none() {
                if t.kind.auth_ref().is_some() && auth.is_none()
                    || t.kind.connection_ref().is_some() && conn.is_none()
                {
                    return Err(ValidationErrors::single(
                        "tools",
                        "missing auth config or connection",
                    ));
                }
                obj.insert("key".into(), Value::String(t.id.to_string()));
            }
            if let Some(a) = auth {
                obj.insert("auth".into(), Value::String(a));
            }
            if let Some(c) = conn {
                obj.insert("connection".into(), Value::String(c));
            }
            // Keep `kind` last so the short fields read first.
            let kind = obj.remove("kind");
            if let Some(k) = kind {
                obj.insert("kind".into(), k);
            }
            Ok(v)
        })
        .collect::<Result<_, _>>()?;
    let resources: Vec<ResourceInput> = resources
        .into_iter()
        .map(|r| ResourceInput {
            name: r.name,
            description: r.description,
            mime_type: r.mime_type,
            content: r.content,
        })
        .collect();
    let prompts: Vec<PromptInput> = prompts
        .into_iter()
        .map(|p| PromptInput {
            name: p.name,
            description: p.description,
            arguments: p.arguments,
            template: p.template,
        })
        .collect();
    Ok(BundleFile {
        // Version 1 readers can still take a file without the v2 sections.
        version: if resources.is_empty() && prompts.is_empty() {
            1
        } else {
            BUNDLE_VERSION
        },
        project,
        auth_configs: auths
            .into_iter()
            .map(|a| AuthConfigInput {
                name: a.name,
                kind: a.kind,
                secret_ref: a.secret_ref,
            })
            .collect(),
        db_connections: conns.iter().map(|c| c.input()).collect(),
        tools,
        resources,
        prompts,
        variables: None,
        secrets: None,
        overridable: None,
    })
}

/// Drops null/empty noise from an exported tool so the YAML stays readable.
fn tidy(tool: &mut Value) {
    let drop_null = |m: &mut Map<String, Value>, keys: &[&str]| {
        for k in keys {
            if m.get(*k).is_some_and(Value::is_null) {
                m.remove(*k);
            }
        }
    };
    let Some(obj) = tool.as_object_mut() else {
        return;
    };
    drop_null(obj, &["response_shape"]);
    if obj.get("description").and_then(Value::as_str) == Some("") {
        obj.remove("description");
    }
    if obj.get("require_approval") == Some(&Value::Bool(false)) {
        obj.remove("require_approval");
    }
    if obj
        .get("tags")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        obj.remove("tags");
    }
    if let Some(kind) = obj.get_mut("kind").and_then(Value::as_object_mut) {
        kind.remove("auth_ref");
        kind.remove("connection_id");
        drop_null(kind, &["body_schema"]);
        if let Some(params) = kind
            .get_mut("mode")
            .and_then(|m| m.get_mut("params"))
            .and_then(Value::as_array_mut)
        {
            for p in params.iter_mut().filter_map(Value::as_object_mut) {
                drop_null(p, &["description"]);
                if p.get("required") == Some(&Value::Bool(false)) {
                    p.remove("required");
                }
            }
        }
        if kind
            .get("params")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            kind.remove("params");
        }
        if let Some(params) = kind.get_mut("params").and_then(Value::as_array_mut) {
            for p in params.iter_mut().filter_map(Value::as_object_mut) {
                drop_null(p, &["description", "fixed_value"]);
                if p.get("required") == Some(&Value::Bool(false)) {
                    p.remove("required");
                }
            }
        }
    }
}

/// Parses YAML (or JSON) into a bundle. Errors name the offending entry.
pub fn parse_bundle(text: &str) -> Result<Bundle, ValidationErrors> {
    let file: BundleFile = serde_yaml_ng::from_str(text)
        .map_err(|e| ValidationErrors::single("content", format!("not a valid tools file: {e}")))?;
    if !(1..=BUNDLE_VERSION).contains(&file.version) {
        return Err(ValidationErrors::single(
            "version",
            format!(
                "unsupported version {}; this mcp-forge reads versions 1 to {BUNDLE_VERSION}",
                file.version
            ),
        ));
    }
    let v2 = file.version >= 2;
    let mut errs = ValidationErrors::default();
    for (section, present) in [
        ("variables", file.variables.is_some()),
        ("secrets", file.secrets.is_some()),
        ("overridable", file.overridable.is_some()),
    ] {
        if present {
            errs.push(
                section,
                "only templates have variables, secrets or overridable",
            );
        }
    }
    if !v2 {
        if !file.resources.is_empty() {
            errs.push("resources", "resources need `version: 2`");
        }
        if !file.prompts.is_empty() {
            errs.push("prompts", "prompts need `version: 2`");
        }
    }
    let mut tools = Vec::with_capacity(file.tools.len());
    for (i, mut raw) in file.tools.into_iter().enumerate() {
        let auth = match raw.as_object_mut().and_then(|o| o.remove("auth")) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s),
            Some(_) => {
                errs.push(
                    format!("tools[{i}].auth"),
                    "must be the name of an auth config",
                );
                None
            }
        };
        let key = match raw.as_object_mut().and_then(|o| o.remove("key")) {
            None | Some(Value::Null) => None,
            Some(_) if !v2 => {
                errs.push(format!("tools[{i}].key"), "tool keys need `version: 2`");
                None
            }
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s),
            Some(_) => {
                errs.push(format!("tools[{i}].key"), "must be a non-empty string");
                None
            }
        };
        let overridable = match raw.as_object_mut().and_then(|o| o.remove("overridable")) {
            None | Some(Value::Null) => None,
            Some(_) if !v2 => {
                errs.push(
                    format!("tools[{i}].overridable"),
                    "overridable needs `version: 2`",
                );
                None
            }
            Some(v) => match serde_json::from_value::<Vec<String>>(v) {
                Ok(list) => Some(list),
                Err(_) => {
                    errs.push(
                        format!("tools[{i}].overridable"),
                        "must be a list of field names",
                    );
                    None
                }
            },
        };
        let connection = match raw.as_object_mut().and_then(|o| o.remove("connection")) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s),
            Some(_) => {
                errs.push(
                    format!("tools[{i}].connection"),
                    "must be the name of a DB connection",
                );
                None
            }
        };
        if raw.pointer("/kind/auth_ref").is_some_and(|v| !v.is_null()) {
            errs.push(
                format!("tools[{i}].kind.auth_ref"),
                "use `auth: <auth config name>` instead of an id",
            );
            continue;
        }
        if raw
            .pointer("/kind/connection_id")
            .is_some_and(|v| !v.is_null())
        {
            errs.push(
                format!("tools[{i}].kind.connection_id"),
                "use `connection: <connection name>` instead of an id",
            );
            continue;
        }
        // Resolved from `connection` by the store.
        if let Some(kind) = raw.get_mut("kind").and_then(Value::as_object_mut) {
            if matches!(
                kind.get("type").and_then(Value::as_str),
                Some("sql" | "nosql")
            ) {
                kind.insert(
                    "connection_id".into(),
                    Value::String(Uuid::nil().to_string()),
                );
            }
        }
        match serde_json::from_value::<ToolInput>(raw) {
            Ok(input) => tools.push(BundleTool {
                input,
                auth,
                connection,
                key,
                overridable,
            }),
            Err(e) => errs.push(format!("tools[{i}]"), e.to_string()),
        }
    }
    errs.into_result()?;
    Ok(Bundle {
        project: file.project,
        auth_configs: file.auth_configs,
        db_connections: file.db_connections,
        tools,
        resources: file.resources,
        prompts: file.prompts,
    })
}

impl Bundle {
    /// The parts the store imports.
    pub fn parts(&self) -> forge_store::BundleParts<'_> {
        forge_store::BundleParts {
            auths: &self.auth_configs,
            conns: &self.db_connections,
            tools: &self.tools,
            resources: &self.resources,
            prompts: &self.prompts,
        }
    }
}

/// Connections with `full_access` only import with explicit confirmation.
pub fn check_full_access(bundle: &Bundle, confirmed: bool) -> Result<(), StoreError> {
    if confirmed {
        return Ok(());
    }
    let mut errs = ValidationErrors::default();
    for (i, c) in bundle.db_connections.iter().enumerate() {
        if c.access_mode == forge_core::AccessMode::FullAccess {
            errs.push(
                format!("db_connections[{i}].access_mode"),
                "full_access lets agents change and delete data; confirm the import to allow it",
            );
        }
    }
    errs.into_result().map_err(StoreError::from)
}

/// Checks each SQL tool's statement against its connection's dialect (from
/// the bundle, else already in the project).
pub async fn check_sql_tools(
    store: &TenantStore,
    project_id: Uuid,
    bundle: &Bundle,
) -> Result<(), StoreError> {
    let drivers: HashMap<String, DbConnectionInput> = store
        .list_connections(project_id)
        .await?
        .into_iter()
        .map(|c| (c.name.clone(), c.input()))
        .collect();
    check_connections(drivers, bundle)
}

pub(crate) fn check_connections(
    mut drivers: HashMap<String, DbConnectionInput>,
    bundle: &Bundle,
) -> Result<(), StoreError> {
    for c in &bundle.db_connections {
        drivers.insert(c.name.clone(), c.clone());
    }
    let mut errs = ValidationErrors::default();
    for (i, t) in bundle.tools.iter().enumerate() {
        // Unknown connection names are reported by the store import.
        let Some(conn) = t.connection.as_ref().and_then(|n| drivers.get(n)) else {
            continue;
        };
        let checked = match &t.input.kind {
            ToolKind::Sql(_) if !conn.driver.is_sql() => Err(ValidationErrors::single(
                "kind.connection_id",
                "pick a SQL connection; this one runs NoSQL tools",
            )),
            ToolKind::Sql(spec) => forge_exec_sql::check_query_tool(spec, conn),
            ToolKind::Nosql(spec) => forge_exec_nosql::check_tool(spec, conn),
            _ => continue,
        };
        if let Err(e) = checked {
            for f in e.errors {
                errs.push(format!("tools[{i}].{}", f.field), f.message);
            }
        }
    }
    errs.into_result().map_err(StoreError::from)
}

#[cfg(test)]
#[path = "../tests/unit/bundle.rs"]
mod tests;
