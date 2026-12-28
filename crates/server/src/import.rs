//! OpenAPI 3.x / Swagger 2.0 import: preview (parse + propose tools) and commit (store selected).
//!
//! The spec text travels with both calls, so the server keeps no import state.
//! A URL is fetched only when the user asks for it in the preview call.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, FromRequestParts};
use axum::routing::{get, post};
use axum::{Json, Router};
use forge_core::ValidationErrors;
use forge_exec_http::egress;
use forge_importers::openapi3::{self, BuiltOperation, Imported};
use forge_importers::{import_text, unique_name, ImportError};
use forge_store::{NewSpec, SpecRecord, StoreError};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::api::{collect, ApiError, ApiJson, ApiPath};
use crate::workspace::{Workspace, Write};

/// Specs like GitHub's are ~14 MB; leave room for JSON escaping.
pub(crate) const MAX_SPEC_BYTES: usize = 48 * 1024 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

pub fn router<S>() -> Router<S>
where
    Workspace: FromRequestParts<S>,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route(
            "/projects/{project_id}/import/openapi/preview",
            post(preview).layer(DefaultBodyLimit::max(MAX_SPEC_BYTES)),
        )
        .route(
            "/projects/{project_id}/import/openapi",
            post(commit).layer(DefaultBodyLimit::max(MAX_SPEC_BYTES)),
        )
        .route("/projects/{project_id}/specs", get(list_specs))
}

#[derive(Deserialize)]
struct PreviewRequest {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    /// The URL is a GraphQL endpoint: run introspection instead of a GET.
    #[serde(default)]
    graphql: bool,
    /// Auth config for the introspection request.
    #[serde(default)]
    auth_ref: Option<Uuid>,
}

/// Runs the introspection query against a GraphQL endpoint; the result is
/// the importable document.
pub(crate) async fn introspect(
    ws: &Workspace,
    project_id: Uuid,
    url: &str,
    auth_ref: Option<Uuid>,
) -> Result<String, ApiError> {
    use forge_exec_http::graphql::{read_response, GraphqlResult, INTROSPECTION_QUERY};
    let spec = forge_core::GraphqlSpec {
        endpoint: url.to_owned(),
        operation: forge_core::GraphqlOperation::Query,
        document: INTROSPECTION_QUERY.into(),
        operation_name: Some("IntrospectionQuery".into()),
        variables: vec![],
        auth_ref,
        timeout_ms: 30_000,
    };
    let auth = match auth_ref {
        Some(id) => Some(ws.store.get_auth_config(project_id, id).await?),
        None => None,
    };
    let fail = |m: String| ApiError::BadRequest(format!("Introspection of {url} failed: {m}"));
    let token = match auth.as_ref().filter(|a| a.kind.is_oauth()) {
        Some(a) => Some(
            forge_mcp::oauth::access_token(
                &ws.store,
                &ws.exec,
                a,
                forge_mcp::oauth::Who {
                    person: None,
                    tool: "introspection",
                },
                None,
            )
            .await
            .map_err(|e| fail(e.to_string()))?,
        ),
        None => None,
    };
    let out = ws
        .exec
        .http
        .execute_graphql(
            &spec,
            auth.as_ref(),
            token.as_deref(),
            &serde_json::Map::new(),
        )
        .await
        .map_err(|e| fail(e.to_string()))?;
    if !out.is_success() {
        let excerpt: String = out.body.chars().take(300).collect();
        return Err(fail(format!("{} {excerpt}", out.status_line())));
    }
    match read_response(&out.body) {
        GraphqlResult::Data(d) => Ok(format!("{{\"data\":{d}}}")),
        GraphqlResult::Errors { messages, .. } => Err(fail(format!(
            "{} (some APIs turn introspection off; upload the schema file instead)",
            messages.join("; ")
        ))),
        GraphqlResult::NotGraphql => Err(fail("the answer isn't a GraphQL response".into())),
    }
}

async fn preview(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<PreviewRequest>,
) -> Result<Json<Value>, ApiError> {
    ws.store.get_project(project_id).await?;
    if let Some(u) = req.url.as_deref().filter(|u| !u.trim().is_empty()) {
        if req.content.as_deref().is_none_or(|c| c.trim().is_empty()) {
            ws.check_fetch_url("url", u.trim())?;
        }
    }
    let (content, source_url) = match (req.content, req.url) {
        (Some(c), _) if !c.trim().is_empty() => (c, None),
        (_, Some(u)) if !u.trim().is_empty() && req.graphql => (
            introspect(&ws, project_id, u.trim(), req.auth_ref).await?,
            Some(u.trim().to_owned()),
        ),
        (_, Some(u)) if !u.trim().is_empty() => {
            (fetch_spec(&ws, u.trim()).await?, Some(u.trim().to_owned()))
        }
        _ => {
            return Err(ApiError::BadRequest(
                "Send the spec text or a URL to fetch it from.".into(),
            ))
        }
    };
    let (imported, converted) = run_import(&content, req.base_url, source_url.clone())?;
    let existing = ws.store.tool_names(project_id).await?;
    let names = assign_names(&imported.operations, &existing);
    let operations: Vec<Value> = imported
        .operations
        .iter()
        .map(|o| {
            let mut sum = serde_json::to_value(o.summary()).expect("summary serializes");
            sum["name"] = json!(names[&o.key]);
            sum
        })
        .collect();
    Ok(Json(json!({
        "info": imported.info,
        "operations": operations,
        "any_auth": imported.operations.iter().any(|o| o.needs_auth),
        // Sent back when fetched or converted: the client commits this text.
        "content": converted.as_ref().or(source_url.as_ref().map(|_| &content)),
        "source_url": source_url,
    })))
}

#[derive(Deserialize)]
struct SelectedOp {
    key: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct CommitRequest {
    content: String,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    auth_ref: Option<Uuid>,
    operations: Vec<SelectedOp>,
}

async fn commit(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<CommitRequest>,
) -> Result<Json<Value>, ApiError> {
    if req.operations.is_empty() {
        return Err(ApiError::BadRequest(
            "Select at least one operation to import.".into(),
        ));
    }
    let base_url_opt = req.base_url.clone().filter(|b| !b.trim().is_empty());
    let (imported, converted) = run_import(&req.content, req.base_url, req.source_url.clone())?;
    let existing = ws.store.tool_names(project_id).await?;
    let names = assign_names(&imported.operations, &existing);
    let by_key: HashMap<&str, &BuiltOperation> = imported
        .operations
        .iter()
        .map(|o| (o.key.as_str(), o))
        .collect();
    // Without any security info in the spec, the chosen auth applies to everything.
    let any_auth = imported.operations.iter().any(|o| o.needs_auth);

    let mut errs = ValidationErrors::default();
    let mut tools = Vec::new();
    let mut seen = HashSet::new();
    for (i, sel) in req.operations.iter().enumerate() {
        let field = format!("operations[{i}]");
        let Some(op) = by_key.get(sel.key.as_str()) else {
            errs.push(
                field,
                format!("`{}` isn't an operation in this spec", sel.key),
            );
            continue;
        };
        if !seen.insert(sel.key.as_str()) {
            errs.push(field, format!("`{}` is selected twice", sel.key));
            continue;
        }
        if !op.supported {
            errs.push(
                field,
                format!("`{}` can't be imported: {}", sel.key, op.warnings.join(" ")),
            );
            continue;
        }
        let mut tool = op.tool.clone();
        tool.name = sel.name.clone().unwrap_or_else(|| names[&op.key].clone());
        if op.needs_auth || !any_auth {
            tool.kind.set_auth_ref(req.auth_ref);
        }
        collect(
            &mut errs,
            ws.check_write_at(&format!("operations[{i}]"), Write::Tool(&tool)),
        )?;
        tools.push((tool, op.op_id()));
    }
    errs.into_result().map_err(|e| ApiError::Store(e.into()))?;

    let spec = NewSpec {
        kind: imported.info.kind.clone(),
        title: imported.info.title.clone(),
        version: imported.info.api_version.clone(),
        source_url: req.source_url,
        filename: req.filename,
        // A HAR or curl original can hold cookies and tokens: keep the conversion.
        raw: converted.unwrap_or(req.content),
        options: json!({ "base_url": base_url_opt, "auth_ref": req.auth_ref }),
    };
    let (record, created) = ws.store.import_tools(project_id, &spec, &tools).await?;
    ws.changes.notify(project_id);
    tracing::info!(project = %project_id, spec = %record.id, kind = %record.kind, tools = created.len(), "imported spec");
    Ok(Json(json!({ "spec": record, "created": created })))
}

async fn list_specs(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
) -> Result<Json<Vec<SpecRecord>>, ApiError> {
    Ok(Json(ws.store.list_specs(project_id).await?))
}

/// Imports any supported text. For Postman, HAR and curl the second value
/// is the converted OpenAPI document (no secrets), which is what gets
/// stored and sent back to the client, never the original.
pub(crate) fn run_import(
    content: &str,
    base_url: Option<String>,
    source_url: Option<String>,
) -> Result<(Imported, Option<String>), ApiError> {
    import_text(
        content,
        &openapi3::Options {
            base_url,
            source_url,
        },
    )
    .map_err(import_error)
}

pub(crate) fn import_error(e: ImportError) -> ApiError {
    ApiError::Store(StoreError::Validation(ValidationErrors::single(
        "content",
        e.to_string(),
    )))
}

/// Final tool names: the importer's names, renamed (`_2`, …) where they would
/// clash with tools already in the project. Deterministic, so the preview
/// shows exactly the names the commit will create.
fn assign_names(ops: &[BuiltOperation], existing: &[String]) -> HashMap<String, String> {
    let mut taken: HashSet<String> = existing.iter().cloned().collect();
    let spec_names: HashSet<&str> = ops.iter().map(|o| o.tool.name.as_str()).collect();
    // Reserve the spec's own names first so renamed ones can't steal them.
    for n in &spec_names {
        if !existing.iter().any(|e| e == n) {
            taken.insert((*n).to_owned());
        }
    }
    ops.iter()
        .map(|o| {
            let name = if existing.iter().any(|e| e == &o.tool.name) {
                unique_name(o.tool.name.clone(), &mut taken)
            } else {
                o.tool.name.clone()
            };
            (o.key.clone(), name)
        })
        .collect()
}

/// Fetches a spec from a URL the user typed. http(s) only, size- and time-capped.
pub(crate) async fn fetch_spec(ws: &Workspace, url: &str) -> Result<String, ApiError> {
    let policy = ws.egress;
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| ApiError::BadRequest(format!("That URL isn't valid: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ApiError::BadRequest(
            "Only http and https URLs can be fetched.".into(),
        ));
    }
    egress::check_url(&parsed, policy)
        .map_err(|m| ApiError::BadRequest(format!("Couldn't fetch the spec: {m}")))?;
    // The site only: the rest of the address may hold a key.
    let site = crate::hosted::telemetry::shown_endpoint(url);
    tracing::info!(%site, "fetching spec (user request)");
    let redirects = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > 5 {
            attempt.error("too many redirects")
        } else if let Err(m) = egress::check_url(attempt.url(), policy) {
            attempt.error(m)
        } else {
            attempt.follow()
        }
    });
    let client = egress::client_builder(policy)
        .timeout(FETCH_TIMEOUT)
        .redirect(redirects)
        .user_agent(ws.exec.http.user_agent())
        .build()
        .expect("static client config");
    let fail = |e: reqwest::Error| {
        let why = egress::blocked_reason(&e).unwrap_or_else(|| e.without_url().to_string());
        ApiError::BadRequest(format!("Couldn't fetch the spec: {why}"))
    };
    let mut resp = client.get(parsed).send().await.map_err(fail)?;
    if !resp.status().is_success() {
        return Err(ApiError::BadRequest(format!(
            "Couldn't fetch the spec: the server answered {}.",
            resp.status()
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(fail)? {
        if bytes.len() + chunk.len() > MAX_SPEC_BYTES {
            return Err(ApiError::BadRequest(
                "That spec is larger than 48 MB.".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes)
        .map_err(|_| ApiError::BadRequest("The fetched spec isn't UTF-8 text.".into()))
}

#[cfg(test)]
#[path = "../tests/unit/import.rs"]
mod tests;
