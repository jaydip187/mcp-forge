//! REST API for MCP resources and prompts, plus a view of exactly what
//! agents see (written resources, database schemas, shared specs).

use axum::extract::{FromRequestParts, Query};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use forge_core::{PromptDef, PromptInput, ResourceDef, ResourceInput};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::api::{checked, ApiError, ApiJson, ApiPath, CheckQuery};
use crate::workspace::Workspace;

type ApiResult<T> = Result<T, ApiError>;

pub fn routes<S>() -> Router<S>
where
    Workspace: FromRequestParts<S>,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route(
            "/projects/{project_id}/resources",
            get(list_resources).post(create_resource),
        )
        .route(
            "/projects/{project_id}/resources/{resource_id}",
            get(get_resource)
                .put(update_resource)
                .delete(delete_resource),
        )
        .route(
            "/projects/{project_id}/resources/check",
            axum::routing::post(check_resource),
        )
        .route(
            "/projects/{project_id}/prompts",
            get(list_prompts).post(create_prompt),
        )
        .route(
            "/projects/{project_id}/prompts/check",
            axum::routing::post(check_prompt),
        )
        .route(
            "/projects/{project_id}/prompts/{prompt_id}",
            get(get_prompt).put(update_prompt).delete(delete_prompt),
        )
        .route(
            "/projects/{project_id}/prompts/{prompt_id}/render",
            axum::routing::post(render_prompt),
        )
        .route("/projects/{project_id}/mcp-resources", get(mcp_resources))
        .route(
            "/projects/{project_id}/mcp-resources/read",
            get(read_mcp_resource),
        )
}

async fn list_resources(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
) -> ApiResult<Json<Vec<ResourceDef>>> {
    Ok(Json(ws.store.list_resources(project_id).await?))
}

async fn get_resource(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<Json<ResourceDef>> {
    Ok(Json(ws.store.get_resource(project_id, id).await?))
}

async fn create_resource(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<ResourceInput>,
) -> ApiResult<(StatusCode, Json<ResourceDef>)> {
    let r = ws.store.create_resource(project_id, &input).await?;
    ws.changes.notify(project_id);
    Ok((StatusCode::CREATED, Json(r)))
}

/// Validates a resource without saving it (see `api::checked`).
async fn check_resource(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    Query(q): Query<CheckQuery>,
    ApiJson(input): ApiJson<ResourceInput>,
) -> ApiResult<StatusCode> {
    let mut errs = input.validate().err().unwrap_or_default();
    let taken = ws.store.list_resources(project_id).await?;
    if taken
        .iter()
        .any(|r| r.name == input.name && Some(r.id) != q.id)
    {
        errs.push(
            "name",
            format!(
                "a resource named `{}` already exists in this project",
                input.name
            ),
        );
    }
    checked(errs)
}

async fn update_resource(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(input): ApiJson<ResourceInput>,
) -> ApiResult<Json<ResourceDef>> {
    let r = ws.store.update_resource(project_id, id, &input).await?;
    ws.changes.notify(project_id);
    Ok(Json(r))
}

async fn delete_resource(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    ws.store.delete_resource(project_id, id).await?;
    ws.changes.notify(project_id);
    Ok(StatusCode::NO_CONTENT)
}

async fn list_prompts(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
) -> ApiResult<Json<Vec<PromptDef>>> {
    Ok(Json(ws.store.list_prompts(project_id).await?))
}

async fn get_prompt(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<Json<PromptDef>> {
    Ok(Json(ws.store.get_prompt(project_id, id).await?))
}

async fn create_prompt(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<PromptInput>,
) -> ApiResult<(StatusCode, Json<PromptDef>)> {
    let p = ws.store.create_prompt(project_id, &input).await?;
    ws.changes.notify(project_id);
    Ok((StatusCode::CREATED, Json(p)))
}

/// Validates a prompt without saving it (see `api::checked`).
async fn check_prompt(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    Query(q): Query<CheckQuery>,
    ApiJson(input): ApiJson<PromptInput>,
) -> ApiResult<StatusCode> {
    let mut errs = input.validate().err().unwrap_or_default();
    let taken = ws.store.list_prompts(project_id).await?;
    if taken
        .iter()
        .any(|p| p.name == input.name && Some(p.id) != q.id)
    {
        errs.push(
            "name",
            format!(
                "a prompt named `{}` already exists in this project",
                input.name
            ),
        );
    }
    checked(errs)
}

async fn update_prompt(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(input): ApiJson<PromptInput>,
) -> ApiResult<Json<PromptDef>> {
    let p = ws.store.update_prompt(project_id, id, &input).await?;
    ws.changes.notify(project_id);
    Ok(Json(p))
}

async fn delete_prompt(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    ws.store.delete_prompt(project_id, id).await?;
    ws.changes.notify(project_id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct RenderRequest {
    #[serde(default)]
    arguments: Map<String, Value>,
}

/// The prompt as an agent would get it, for the UI preview.
async fn render_prompt(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(req): ApiJson<RenderRequest>,
) -> ApiResult<Json<Value>> {
    let p = ws.store.get_prompt(project_id, id).await?;
    Ok(Json(match p.render(&req.arguments) {
        Ok(text) => json!({ "text": text }),
        Err(e) => json!({ "error": e }),
    }))
}

/// Every resource agents can list, as MCP shows them.
async fn mcp_resources(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
) -> ApiResult<Json<Value>> {
    let settings = ws.store.get_project(project_id).await?.settings;
    let items = forge_mcp::context::list_resources(&ws.store, project_id, &settings).await?;
    Ok(Json(serde_json::to_value(items).unwrap_or(Value::Null)))
}

#[derive(Deserialize)]
struct ReadQuery {
    uri: String,
}

/// One resource's content, as an agent would read it, but with the whole
/// reason when a database can't be reached.
async fn read_mcp_resource(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    Query(q): Query<ReadQuery>,
) -> ApiResult<Json<Value>> {
    let settings = ws.store.get_project(project_id).await?.settings;
    match forge_mcp::context::read_resource(
        &ws.store, &ws.exec, project_id, &settings, &q.uri, true,
    )
    .await?
    {
        forge_mcp::context::Read::Found { text, mime } => Ok(Json(
            json!({ "uri": q.uri, "mime_type": mime, "text": text }),
        )),
        forge_mcp::context::Read::NotFound => Err(ApiError::Store(
            forge_store::StoreError::NotFound("resource"),
        )),
    }
}
