//! REST API under `/api`: CRUD for projects, tools, auth configs and DB connections.
//!
//! Errors are JSON: `{"error": {"code", "message", "fields"?}}` with
//! 400 (malformed request), 404, 409 (conflict), 422 (validation) or 500.

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{FromRequest, FromRequestParts, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use forge_core::{
    AuthConfig, AuthConfigInput, DbConnection, DbConnectionInput, Project, ProjectInput, SecretRef,
    SqlMode, ToolDef, ToolInput, ToolKind, ValidationErrors,
};
use forge_exec_http::ExecError;
use forge_exec_sql::SqlError;
use forge_mcp::RunOutcome;
use forge_store::StoreError;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::faults::internal_message;
use crate::login::CurrentUser;
use crate::workspace::{Mode, Workspace, Write};
use crate::AppState;

/// Routes that read the self-hosted server's own settings, not project data.
pub fn local_router() -> Router<AppState> {
    Router::new().route("/info", get(info))
}

/// The project routes, for any state that provides a [`Workspace`].
pub fn router<S>() -> Router<S>
where
    Workspace: FromRequestParts<S>,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/projects", get(list_projects).post(create_project))
        .route(
            "/projects/{project_id}/tools/check",
            axum::routing::post(check_tool),
        )
        .route(
            "/projects/{project_id}/auth-configs/check",
            axum::routing::post(check_auth_config),
        )
        .route(
            "/projects/{project_id}/db-connections/check",
            axum::routing::post(check_connection),
        )
        .route(
            "/projects/{project_id}",
            get(get_project).put(update_project).delete(delete_project),
        )
        .route(
            "/projects/{project_id}/settings",
            axum::routing::put(update_settings),
        )
        .route(
            "/projects/{project_id}/tools",
            get(list_tools).post(create_tool),
        )
        .route(
            "/projects/{project_id}/tools/{tool_id}",
            get(get_tool).put(update_tool).delete(delete_tool),
        )
        .route(
            "/projects/{project_id}/tools/{tool_id}/mcp",
            get(get_tool_mcp_view),
        )
        .route(
            "/projects/{project_id}/tools/{tool_id}/test",
            axum::routing::post(test_tool),
        )
        .route(
            "/projects/{project_id}/tools/{tool_id}/overrides/reset",
            axum::routing::post(reset_overrides),
        )
        .route("/projects/{project_id}/export", get(export_bundle))
        .route(
            "/projects/{project_id}/import/bundle",
            axum::routing::post(import_bundle)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route(
            "/projects/{project_id}/auth-configs",
            get(list_auth_configs).post(create_auth_config),
        )
        .route(
            "/projects/{project_id}/auth-configs/{auth_id}",
            get(get_auth_config)
                .put(update_auth_config)
                .delete(delete_auth_config),
        )
        .route(
            "/projects/{project_id}/db-connections",
            get(list_connections).post(create_connection),
        )
        .route(
            "/projects/{project_id}/db-connections/{conn_id}",
            get(get_connection)
                .put(update_connection)
                .delete(delete_connection),
        )
        .route(
            "/projects/{project_id}/db-connections/{conn_id}/test",
            axum::routing::post(test_connection),
        )
        .route("/projects/{project_id}/audit", get(list_audit))
        .route(
            "/projects/{project_id}/db-connections/{conn_id}/exploration-tools",
            axum::routing::post(add_exploration_tools),
        )
        .merge(crate::context_api::routes())
        .merge(crate::lint_api::routes())
        .fallback(|| async { ApiError::Store(StoreError::NotFound("route")) })
}

// ---- errors & extractors ----------------------------------------------------

#[derive(Debug)]
pub enum ApiError {
    BadRequest(String),
    /// An upstream service (the Anthropic API) failed.
    BadGateway(String),
    /// The signed-in account lacks the permission (Stage 22).
    Forbidden,
    /// A self-hosted-only operation asked for in hosted mode.
    NotAvailableInHostedMode,
    /// A tenant limit was reached (hosted test console): 429 with
    /// `Retry-After`.
    Limited {
        message: String,
        retry_after: std::time::Duration,
    },
    /// Something failed on our side; the details are in the server log.
    Internal(String),
    Store(StoreError),
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        ApiError::Store(e)
    }
}

impl From<JsonRejection> for ApiError {
    fn from(r: JsonRejection) -> Self {
        ApiError::BadRequest(r.body_text())
    }
}

impl From<PathRejection> for ApiError {
    fn from(r: PathRejection) -> Self {
        ApiError::BadRequest(r.body_text())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, mut body) = match self {
            ApiError::Limited {
                message,
                retry_after,
            } => {
                // Whole seconds, at least one.
                let secs = retry_after.as_millis().div_ceil(1000).max(1) as u64;
                let mut r = (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({ "error": {
                        "code": "rate_limited",
                        "message": message,
                        "retry_after_secs": secs,
                    } })),
                )
                    .into_response();
                r.headers_mut().insert(
                    axum::http::header::RETRY_AFTER,
                    axum::http::HeaderValue::from(secs),
                );
                return r;
            }
            ApiError::Internal(msg) => {
                tracing::error!(error = %msg, "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "code": "internal", "message": internal_message() }),
                )
            }
            ApiError::BadRequest(msg) => (
                StatusCode::BAD_REQUEST,
                json!({ "code": "bad_request", "message": msg }),
            ),
            ApiError::BadGateway(msg) => (
                StatusCode::BAD_GATEWAY,
                json!({ "code": "upstream", "message": msg }),
            ),
            ApiError::Forbidden => (
                StatusCode::FORBIDDEN,
                json!({ "code": "forbidden", "message": "your account doesn't have permission for this (ask an admin)" }),
            ),
            ApiError::NotAvailableInHostedMode => (
                StatusCode::NOT_FOUND,
                json!({ "code": "not_available_in_hosted_mode", "message": "this isn't available in hosted mode" }),
            ),
            ApiError::Store(StoreError::NotFound(what)) => (
                StatusCode::NOT_FOUND,
                json!({ "code": "not_found", "message": format!("{what} not found") }),
            ),
            ApiError::Store(StoreError::Conflict(msg)) => (
                StatusCode::CONFLICT,
                json!({ "code": "conflict", "message": msg }),
            ),
            ApiError::Store(StoreError::Validation(errs)) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({
                    "code": "validation",
                    "message": errs.to_string(),
                    "fields": errs.errors,
                }),
            ),
            ApiError::Store(e) => {
                tracing::error!(error = %e, "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "code": "internal", "message": internal_message() }),
                )
            }
        };
        crate::faults::add_reference(status, &mut body);
        (status, Json(json!({ "error": body }))).into_response()
    }
}

/// `Json` with rejections mapped to our error shape.
#[derive(FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub struct ApiJson<T>(pub T);

/// `Path` with rejections mapped to our error shape.
pub struct ApiPath<T>(pub T);

/// Set on requests whose route is mounted under a `{tenant}` path
/// parameter (the hosted builder API): [`ApiPath`] leaves that parameter
/// out, so handlers see the same parameters as under `/api`.
#[derive(Clone, Copy)]
pub(crate) struct UnderTenantParam;

impl<T, S> FromRequestParts<S> for ApiPath<T>
where
    T: serde::de::DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, ApiError> {
        if parts.extensions.get::<UnderTenantParam>().is_none() {
            let axum::extract::Path(t) =
                axum::extract::Path::<T>::from_request_parts(parts, state).await?;
            return Ok(ApiPath(t));
        }
        let axum::extract::Path(params) =
            axum::extract::Path::<Vec<(String, String)>>::from_request_parts(parts, state).await?;
        let mut values: Vec<Value> = params
            .into_iter()
            .filter(|(k, _)| k != "tenant")
            .map(|(_, v)| Value::String(v))
            .collect();
        let v = if values.len() == 1 {
            values.remove(0)
        } else {
            Value::Array(values)
        };
        serde_json::from_value(v)
            .map(ApiPath)
            .map_err(|e| ApiError::BadRequest(format!("Invalid URL: {e}")))
    }
}

type ApiResult<T> = Result<T, ApiError>;

// ---- projects ---------------------------------------------------------------

/// All projects for admins; members get the ones they have access to.
async fn list_projects(
    ws: Workspace,
    user: Option<Extension<CurrentUser>>,
) -> ApiResult<Json<Vec<Project>>> {
    let all = ws.store.list_projects().await?;
    let user = user.map(|Extension(u)| u);
    if crate::permissions::is_admin(user.as_ref()) {
        return Ok(Json(all));
    }
    // Not an admin, so there is a signed-in member.
    let Some(u) = user else {
        return Ok(Json(vec![]));
    };
    let mut mine = Vec::new();
    for p in all {
        if ws.store.project_access(u.user.id, p.id).await?.is_some() {
            mine.push(p);
        }
    }
    Ok(Json(mine))
}

async fn create_project(
    ws: Workspace,
    ApiJson(input): ApiJson<ProjectInput>,
) -> ApiResult<(StatusCode, Json<Project>)> {
    Ok((
        StatusCode::CREATED,
        Json(ws.store.create_project(&input).await?),
    ))
}

/// What a hosted project linked to a shared one inherits; set by the hosted
/// builder API on project reads.
#[derive(Clone)]
pub(crate) struct Linked(pub Value);

#[derive(serde::Serialize)]
struct ProjectView {
    #[serde(flatten)]
    project: Project,
    #[serde(skip_serializing_if = "Option::is_none")]
    managed: Option<Value>,
}

async fn get_project(
    ws: Workspace,
    linked: Option<Extension<Linked>>,
    ApiPath(id): ApiPath<Uuid>,
) -> ApiResult<Json<ProjectView>> {
    Ok(Json(ProjectView {
        project: ws.store.get_project(id).await?,
        managed: linked.map(|Extension(Linked(v))| v),
    }))
}

async fn update_project(
    ws: Workspace,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<ProjectInput>,
) -> ApiResult<Json<Project>> {
    if ws.mode == Mode::Hosted {
        let current = ws.store.get_project(id).await?;
        ws.check_write(Write::ProjectSlug {
            current: &current.slug,
            new: input.slug.as_deref(),
        })?;
    }
    let project = ws.store.update_project(id, &input).await?;
    ws.changes.notify(id);
    Ok(Json(project))
}

async fn delete_project(ws: Workspace, ApiPath(id): ApiPath<Uuid>) -> ApiResult<StatusCode> {
    ws.store.delete_project(id).await?;
    ws.changes.notify(id);
    Ok(StatusCode::NO_CONTENT)
}

// ---- checks -----------------------------------------------------------------
//
// `POST …/check` runs the validation of create without saving anything and
// reports every problem at once (create stops at the first failing check), so
// the UI can check one step of a form before moving on to the next.

/// Keeps the field errors of a check in `errs` instead of stopping at them.
pub(crate) fn collect(errs: &mut ValidationErrors, r: ApiResult<()>) -> ApiResult<()> {
    match r {
        Err(ApiError::Store(StoreError::Validation(e))) => {
            for f in e.errors {
                if !errs.errors.contains(&f) {
                    errs.errors.push(f);
                }
            }
            Ok(())
        }
        r => r,
    }
}

/// A validation result as an API result, for [`collect`].
pub(crate) fn invalid_if(r: Result<(), ValidationErrors>) -> ApiResult<()> {
    r.map_err(|e| ApiError::Store(e.into()))
}

/// 204 when the input would save, otherwise 422 listing every problem.
pub(crate) fn checked(errs: ValidationErrors) -> ApiResult<StatusCode> {
    invalid_if(errs.into_result())?;
    Ok(StatusCode::NO_CONTENT)
}

/// Takes a secret reference out of a check payload before it is parsed: a bad
/// one is reported on `field` and replaced, so the rest of the form is still
/// checked. Messages never contain the value itself.
pub(crate) fn take_secret_ref(body: &mut Value, field: &str, errs: &mut ValidationErrors) {
    let text = body.get(field).and_then(Value::as_str).unwrap_or_default();
    if let Err(m) = SecretRef::parse(text) {
        errs.push(field, m);
        if let Some(obj) = body.as_object_mut() {
            obj.insert(field.to_owned(), json!("env:UNCHECKED"));
        }
    }
}

/// `?id=` on a check: the item being edited, which may keep its own name.
#[derive(Deserialize)]
pub(crate) struct CheckQuery {
    pub id: Option<Uuid>,
}

pub(crate) fn parse_check<T: serde::de::DeserializeOwned>(body: Value) -> ApiResult<T> {
    serde_json::from_value(body).map_err(|e| ApiError::BadRequest(e.to_string()))
}

async fn check_tool(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<ToolInput>,
) -> ApiResult<StatusCode> {
    let mut errs = ValidationErrors::default();
    collect(&mut errs, invalid_if(input.validate()))?;
    collect(&mut errs, check_shape(&input))?;
    collect(&mut errs, ws.check_write(Write::Tool(&input)))?;
    collect(&mut errs, check_sql(&ws, project_id, &input).await)?;
    collect(
        &mut errs,
        ws.store
            .check_auth_ref(project_id, &input)
            .await
            .map_err(ApiError::Store),
    )?;
    let tools = ws.store.list_tools(project_id).await?;
    if tools.iter().any(|t| t.name == input.name) {
        errs.push(
            "name",
            format!(
                "a tool named `{}` already exists in this project",
                input.name
            ),
        );
    }
    checked(errs)
}

async fn check_auth_config(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    axum::extract::Query(q): axum::extract::Query<CheckQuery>,
    ApiJson(mut body): ApiJson<Value>,
) -> ApiResult<StatusCode> {
    let mut errs = ValidationErrors::default();
    take_secret_ref(&mut body, "secret_ref", &mut errs);
    let input: AuthConfigInput = parse_check(body)?;
    collect(&mut errs, invalid_if(input.validate()))?;
    if !errs.errors.iter().any(|e| e.field == "secret_ref") {
        collect(&mut errs, ws.check_write(Write::AuthConfig(&input)))?;
    }
    let configs = ws.store.list_auth_configs(project_id).await?;
    if configs
        .iter()
        .any(|c| c.name == input.name && Some(c.id) != q.id)
    {
        errs.push(
            "name",
            format!(
                "an auth config named `{}` already exists in this project",
                input.name
            ),
        );
    }
    checked(errs)
}

async fn check_connection(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    axum::extract::Query(q): axum::extract::Query<CheckQuery>,
    ApiJson(mut body): ApiJson<Value>,
) -> ApiResult<StatusCode> {
    let mut errs = ValidationErrors::default();
    take_secret_ref(&mut body, "dsn_ref", &mut errs);
    let req: ConnectionRequest = parse_check(body)?;
    let conns = ws.store.list_connections(project_id).await?;
    let before = conns
        .iter()
        .find(|c| Some(c.id) == q.id)
        .map(|c| c.access_mode);
    collect(&mut errs, check_driver(&req))?;
    if !errs.errors.iter().any(|e| e.field == "dsn_ref") {
        collect(&mut errs, ws.check_write(Write::Connection(&req.input)))?;
    }
    collect(&mut errs, check_full_access(&req, before))?;
    collect(&mut errs, invalid_if(req.input.validate()))?;
    if conns
        .iter()
        .any(|c| c.name == req.input.name && Some(c.id) != q.id)
    {
        errs.push(
            "name",
            format!(
                "a connection named `{}` already exists in this project",
                req.input.name
            ),
        );
    }
    checked(errs)
}

// ---- tools ------------------------------------------------------------------

async fn list_tools(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
) -> ApiResult<Json<Vec<ToolDef>>> {
    Ok(Json(ws.store.list_tools(project_id).await?))
}

async fn create_tool(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<ToolInput>,
) -> ApiResult<(StatusCode, Json<ToolDef>)> {
    check_shape(&input)?;
    ws.check_write(Write::Tool(&input))?;
    check_sql(&ws, project_id, &input).await?;
    let tool = ws.store.create_tool(project_id, &input).await?;
    ws.changes.notify(project_id);
    Ok((StatusCode::CREATED, Json(tool)))
}

async fn get_tool(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<Json<ToolDef>> {
    Ok(Json(ws.store.get_tool(project_id, id).await?))
}

async fn update_tool(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(input): ApiJson<ToolInput>,
) -> ApiResult<Json<ToolDef>> {
    check_shape(&input)?;
    ws.check_write(Write::Tool(&input))?;
    check_sql(&ws, project_id, &input).await?;
    let tool = ws.store.update_tool(project_id, id, &input).await?;
    ws.changes.notify(project_id);
    Ok(Json(tool))
}

async fn delete_tool(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    ws.store.delete_tool(project_id, id).await?;
    ws.changes.notify(project_id);
    Ok(StatusCode::NO_CONTENT)
}

// ---- auth configs -------------------------------------------------------------

async fn list_auth_configs(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
) -> ApiResult<Json<Vec<AuthConfig>>> {
    Ok(Json(ws.store.list_auth_configs(project_id).await?))
}

async fn create_auth_config(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<AuthConfigInput>,
) -> ApiResult<(StatusCode, Json<AuthConfig>)> {
    Ok((
        StatusCode::CREATED,
        Json({
            ws.check_write(Write::AuthConfig(&input))?;
            let a = ws.store.create_auth_config(project_id, &input).await?;
            ws.changes.notify(project_id);
            a
        }),
    ))
}

async fn get_auth_config(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<Json<AuthConfig>> {
    Ok(Json(ws.store.get_auth_config(project_id, id).await?))
}

async fn update_auth_config(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(input): ApiJson<AuthConfigInput>,
) -> ApiResult<Json<AuthConfig>> {
    ws.check_write(Write::AuthConfig(&input))?;
    Ok(Json({
        let a = ws.store.update_auth_config(project_id, id, &input).await?;
        ws.changes.notify(project_id);
        a
    }))
}

async fn delete_auth_config(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    ws.store.delete_auth_config(project_id, id).await?;
    ws.changes.notify(project_id);
    Ok(StatusCode::NO_CONTENT)
}

// ---- DB connections -------------------------------------------------------------

async fn list_connections(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
) -> ApiResult<Json<Vec<DbConnection>>> {
    Ok(Json(ws.store.list_connections(project_id).await?))
}

/// Connection payload plus the explicit opt-in that `full_access` needs.
#[derive(Deserialize)]
struct ConnectionRequest {
    #[serde(flatten)]
    input: DbConnectionInput,
    #[serde(default)]
    confirm_full_access: bool,
}

/// Connections for drivers this build doesn't include can't be saved.
fn check_driver(req: &ConnectionRequest) -> ApiResult<()> {
    if forge_exec_sql::driver_available(req.input.driver) {
        return Ok(());
    }
    Err(ApiError::Store(
        forge_core::ValidationErrors::single("driver", "this build doesn't include DuckDB yet")
            .into(),
    ))
}

/// Switching a connection to `full_access` (agents may run their own
/// writes) must be confirmed explicitly; the UI asks with a warning.
fn check_full_access(
    req: &ConnectionRequest,
    before: Option<forge_core::AccessMode>,
) -> ApiResult<()> {
    use forge_core::AccessMode::FullAccess;
    if req.input.access_mode == FullAccess && before != Some(FullAccess) && !req.confirm_full_access
    {
        return Err(ApiError::Store(
            forge_core::ValidationErrors::single(
                "access_mode",
                "full_access lets agents change and delete data with SQL they write; confirm it with confirm_full_access: true",
            )
            .into(),
        ));
    }
    Ok(())
}

async fn create_connection(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<ConnectionRequest>,
) -> ApiResult<(StatusCode, Json<DbConnection>)> {
    check_driver(&req)?;
    ws.check_write(Write::Connection(&req.input))?;
    check_full_access(&req, None)?;
    Ok((
        StatusCode::CREATED,
        Json({
            let c = ws.store.create_connection(project_id, &req.input).await?;
            ws.changes.notify(project_id);
            c
        }),
    ))
}

async fn get_connection(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<Json<DbConnection>> {
    Ok(Json(ws.store.get_connection(project_id, id).await?))
}

async fn update_connection(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(req): ApiJson<ConnectionRequest>,
) -> ApiResult<Json<DbConnection>> {
    let before = ws.store.get_connection(project_id, id).await?.access_mode;
    check_driver(&req)?;
    ws.check_write(Write::Connection(&req.input))?;
    check_full_access(&req, Some(before))?;
    let conn = ws
        .store
        .update_connection(project_id, id, &req.input)
        .await?;
    // Tool descriptions, schemas (dry_run) and annotations depend on it.
    ws.changes.notify(project_id);
    ws.exec.sql.forget(id).await;
    ws.exec.nosql.forget(id);
    Ok(Json(conn))
}

async fn delete_connection(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    ws.store.delete_connection(project_id, id).await?;
    ws.changes.notify(project_id);
    ws.exec.sql.forget(id).await;
    ws.exec.nosql.forget(id);
    Ok(StatusCode::NO_CONTENT)
}

/// Connects with the saved settings and reports version, user and whether
/// the role can write.
async fn test_connection(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<Json<forge_exec_sql::ConnectionReport>> {
    let conn = ws.store.get_connection(project_id, id).await?;
    if conn.driver.is_sql() {
        Ok(Json(ws.exec.sql.test_connection(&conn).await))
    } else {
        Ok(Json(ws.exec.nosql.test_connection(&conn).await))
    }
}

#[derive(Deserialize)]
struct AuditQuery {
    #[serde(default)]
    limit: Option<u32>,
    /// Only entries older than this (paging).
    #[serde(default)]
    before: Option<chrono::DateTime<chrono::Utc>>,
}

/// SQL write attempts, newest first.
async fn list_audit(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    axum::extract::Query(q): axum::extract::Query<AuditQuery>,
) -> ApiResult<Json<Vec<forge_core::AuditEntry>>> {
    Ok(Json(
        ws.store
            .list_audit(project_id, q.limit.unwrap_or(100), q.before)
            .await?,
    ))
}

#[derive(Deserialize)]
struct ExplorationRequest {
    /// Any of `list_tables`, `describe_table`, `run_sql`.
    modes: Vec<String>,
}

/// Opt-in: creates the chosen exploration tools for a connection, named
/// `{connection}_{mode}`. Modes the connection already has a tool for are
/// skipped. Descriptions stay empty so they're generated from the
/// connection's current settings.
async fn add_exploration_tools(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(req): ApiJson<ExplorationRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let conn = ws.store.get_connection(project_id, id).await?;
    let tools = ws.store.list_tools(project_id).await?;
    let mut to_create = Vec::new();
    let mut existing = Vec::new();
    let mut taken: std::collections::HashSet<String> =
        tools.iter().map(|t| t.name.clone()).collect();
    for (i, m) in req.modes.iter().enumerate() {
        if !conn.driver.is_sql() {
            // NoSQL: list_targets / describe_target / run_query.
            let op = match m.as_str() {
                "list_targets" | "list_tables" => forge_core::LIST_TARGETS,
                "describe_target" | "describe_table" => forge_core::DESCRIBE_TARGET,
                "run_query" | "run_sql" => forge_core::RUN_QUERY,
                other => {
                    return Err(ApiError::Store(
                        forge_core::ValidationErrors::single(
                            format!("modes[{i}]"),
                            format!("unknown mode `{other}`; use list_targets, describe_target or run_query"),
                        )
                        .into(),
                    ))
                }
            };
            let have = tools.iter().find(
                |t| matches!(&t.kind, ToolKind::Nosql(sp) if sp.connection_id == id && sp.operation == op),
            );
            if let Some(t) = have {
                existing.push(t.name.clone());
                continue;
            }
            let name = unique_name(&conn.name, op, &mut taken);
            let input = ToolInput {
                name,
                description: String::new(),
                kind: ToolKind::Nosql(forge_core::NosqlSpec {
                    connection_id: id,
                    operation: op.into(),
                    target: String::new(),
                    body: Value::Null,
                    params: vec![],
                }),
                enabled: true,
                tags: vec!["database".into()],
                response_shape: None,
                require_approval: false,
            };
            ws.check_write_at(&format!("modes[{i}]"), Write::Tool(&input))?;
            to_create.push(input);
            continue;
        }
        let mode = match m.as_str() {
            "list_tables" => SqlMode::ListTables,
            "describe_table" => SqlMode::DescribeTable,
            "run_sql" => SqlMode::RunSql,
            other => {
                return Err(ApiError::Store(
                    forge_core::ValidationErrors::single(
                        format!("modes[{i}]"),
                        format!(
                            "unknown mode `{other}`; use list_tables, describe_table or run_sql"
                        ),
                    )
                    .into(),
                ))
            }
        };
        let have = tools.iter().find(
            |t| matches!(&t.kind, ToolKind::Sql(sp) if sp.connection_id == id && sp.mode == mode),
        );
        if let Some(t) = have {
            existing.push(t.name.clone());
            continue;
        }
        let name = unique_name(&conn.name, mode.as_str(), &mut taken);
        let input = ToolInput {
            name,
            description: String::new(),
            kind: ToolKind::Sql(forge_core::SqlSpec {
                connection_id: id,
                mode,
            }),
            enabled: true,
            tags: vec!["database".into()],
            response_shape: None,
            require_approval: false,
        };
        ws.check_write_at(&format!("modes[{i}]"), Write::Tool(&input))?;
        to_create.push(input);
    }
    // Every mode is checked before any tool is created: all or nothing.
    let mut created = Vec::new();
    for input in &to_create {
        created.push(ws.store.create_tool(project_id, input).await?);
    }
    if !created.is_empty() {
        ws.changes.notify(project_id);
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({ "created": created, "existing": existing })),
    ))
}

/// `<connection>_<suffix>`, made unique among `taken` (and added to it).
fn unique_name(conn: &str, suffix: &str, taken: &mut std::collections::HashSet<String>) -> String {
    let suffix = format!("_{suffix}");
    let base: String = conn
        .chars()
        .take(forge_core::MAX_NAME_LEN - suffix.len() - 3)
        .collect::<String>()
        + &suffix;
    let mut name = base.clone();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{base}_{n}");
        n += 1;
    }
    taken.insert(name.clone());
    name
}

/// Database tools must fit their connection before they're saved: a SQL
/// statement passes the read-only check for the dialect; a NoSQL operation
/// exists for the engine, its target is allowed and its body is safe.
pub(crate) async fn check_sql(
    ws: &Workspace,
    project_id: Uuid,
    input: &ToolInput,
) -> ApiResult<()> {
    if let ToolKind::Chain(c) = &input.kind {
        let tools = ws.store.list_tools(project_id).await?;
        let problems = forge_mcp::chain::check(&input.name, c, &tools);
        if problems.is_empty() {
            return Ok(());
        }
        let mut errs = forge_core::ValidationErrors::default();
        for (f, m) in problems {
            errs.push(f, m);
        }
        return Err(ApiError::Store(StoreError::Validation(errs)));
    }
    let Some(cid) = input.kind.connection_ref() else {
        return Ok(());
    };
    // A missing connection is reported by the store (422 on kind.connection_id).
    let Ok(conn) = ws.store.get_connection(project_id, cid).await else {
        return Ok(());
    };
    let invalid = |e| ApiError::Store(StoreError::Validation(e));
    match &input.kind {
        ToolKind::Sql(_) if !conn.driver.is_sql() => {
            Err(invalid(forge_core::ValidationErrors::single(
                "kind.connection_id",
                "pick a SQL connection; this one runs NoSQL tools",
            )))
        }
        ToolKind::Sql(spec) => {
            forge_exec_sql::check_query_tool(spec, &conn.input()).map_err(invalid)
        }
        ToolKind::Nosql(spec) => forge_exec_nosql::check_tool(spec, &conn.input()).map_err(invalid),
        _ => Ok(()),
    }
}

// ---- info, MCP view, test console ---------------------------------------------

/// What the UI needs to render connection snippets.
async fn info(State(s): State<AppState>) -> Json<Value> {
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string());
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "exe": exe,
        "data_dir": s.data_dir.as_ref().map(|d| d.display().to_string()),
        "auth_required": s.security.admin_token.is_some(),
        "client_id_documents": s.client_docs.is_some(),
    }))
}

/// The tool exactly as MCP clients see it (derived input schema, annotations).
async fn get_tool_mcp_view(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
) -> ApiResult<Json<rmcp::model::Tool>> {
    let tool = ws.store.get_tool(project_id, id).await?;
    let tools: std::collections::HashMap<String, ToolDef> = ws
        .store
        .list_tools(project_id)
        .await?
        .into_iter()
        .map(|t| (t.name.clone(), t))
        .collect();
    let conns: std::collections::HashMap<Uuid, DbConnection> = ws
        .store
        .list_connections(project_id)
        .await?
        .into_iter()
        .map(|c| (c.id, c))
        .collect();
    Ok(Json(forge_mcp::mcp_tool(&tool, &tools, &conns)))
}

#[derive(Deserialize)]
struct TestRequest {
    #[serde(default)]
    arguments: Map<String, Value>,
}

/// Runs a saved tool (even if disabled) and reports the request sent, the raw
/// upstream response and exactly what an agent would receive.
async fn test_tool(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(req): ApiJson<TestRequest>,
) -> ApiResult<Json<Value>> {
    let tool = ws.store.get_tool(project_id, id).await?;
    let settings = ws.store.get_project(project_id).await?.settings;
    // No user when the admin token was used (or sign-in is off).
    let caller = forge_mcp::Caller::console(ws.actor.name());
    // Hosted: counted against the tenant's limits like an MCP call, and
    // run under its ceilings and egress rules. No gate self-hosted.
    let _permit = forge_mcp::enter_gate(
        &ws.store,
        &ws.exec,
        &tool,
        &req.arguments,
        &settings,
        &caller,
    )
    .await
    .map_err(|r| match r.retry_after {
        Some(retry_after) => ApiError::Limited {
            message: r.text,
            retry_after,
        },
        None => ApiError::Internal(r.text),
    })?;
    let run = forge_mcp::run_tool(
        &ws.store,
        &ws.exec,
        &tool,
        &req.arguments,
        &settings,
        &caller,
    )
    .await?;
    let (request, response, error) = match &run.outcome {
        RunOutcome::Sql(Ok(o)) => (
            json!({ "sql": o.sql, "params": o.params }),
            json!({
                "columns": o.columns,
                "rows": o.rows,
                "row_count": o.rows.len(),
                "truncated": o.truncated,
                "masked_columns": o.masked_columns,
                "elapsed_ms": o.elapsed_ms,
                "write": o.write,
            }),
            Value::Null,
        ),
        RunOutcome::Chain(trace) => (
            Value::Null,
            json!({ "steps": trace.steps, "output": trace.output }),
            trace
                .error
                .as_ref()
                .map_or(Value::Null, |m| json!({ "kind": "chain", "message": m })),
        ),
        RunOutcome::Sql(Err(e)) | RunOutcome::Nosql(Err(e)) => {
            (Value::Null, Value::Null, sql_error_json(e))
        }
        RunOutcome::Nosql(Ok(o)) => (
            o.request.clone(),
            json!({
                "documents": o.documents,
                "count": o.documents.len(),
                "truncated": o.truncated,
                "summary": o.summary,
                "masked_fields": o.masked_fields,
                "elapsed_ms": o.elapsed_ms,
                "write": o.write,
            }),
            Value::Null,
        ),
        RunOutcome::Http(Ok(o)) => (
            json!({ "method": o.method, "url": o.url }),
            json!({
                "status": o.status,
                "status_line": o.status_line(),
                "content_type": o.content_type,
                "body": o.body,
                "truncated": o.truncated,
            }),
            Value::Null,
        ),
        RunOutcome::Http(Err(e)) => {
            let err = match e {
                ExecError::InvalidArgs(v) => json!({
                    "kind": "invalid_args", "message": v.to_string(), "fields": v.errors,
                }),
                ExecError::Config(m) => json!({ "kind": "config", "message": m }),
                ExecError::Request(m) => json!({ "kind": "request", "message": m }),
                e @ ExecError::WaitingOnProvider => {
                    json!({ "kind": "config", "message": e.to_string() })
                }
            };
            (Value::Null, Value::Null, err)
        }
    };
    Ok(Json(json!({
        "kind": tool.kind.type_name(),
        "request": request,
        "response": response,
        "error": error,
        "agent_view": { "is_error": run.is_error, "text": run.text },
        // The agent-facing text when shaping changed it (jq, nulls, size cap).
        "shaped": run.shaped,
    })))
}

#[derive(Deserialize, Default)]
struct ResetRequest {
    /// Fields to stop keeping; all of them when absent.
    #[serde(default)]
    fields: Option<Vec<String>>,
}

/// Stops keeping the user's version of some fields on re-import.
async fn reset_overrides(
    ws: Workspace,
    ApiPath((project_id, id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(req): ApiJson<ResetRequest>,
) -> ApiResult<Json<ToolDef>> {
    Ok(Json(
        ws.store
            .reset_overrides(project_id, id, req.fields.as_deref())
            .await?,
    ))
}

/// `tools.yaml` download for a project.
async fn export_bundle(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
) -> ApiResult<axum::response::Response> {
    let project = ws.store.get_project(project_id).await?;
    let yaml = crate::bundle::export_project(&ws.store, project_id).await?;
    let disposition = format!("attachment; filename=\"{}-tools.yaml\"", project.slug);
    Ok((
        [
            (
                axum::http::header::CONTENT_TYPE,
                "application/yaml; charset=utf-8".to_owned(),
            ),
            (axum::http::header::CONTENT_DISPOSITION, disposition),
        ],
        yaml,
    )
        .into_response())
}

#[derive(Deserialize)]
struct BundleImportRequest {
    content: String,
    #[serde(default)]
    on_conflict: forge_store::ConflictPolicy,
    #[serde(default)]
    confirm_full_access: bool,
}

async fn import_bundle(
    ws: Workspace,
    ApiPath(project_id): ApiPath<Uuid>,
    ApiJson(req): ApiJson<BundleImportRequest>,
) -> ApiResult<Json<forge_store::BundleReport>> {
    let mut bundle =
        crate::bundle::parse_bundle(&req.content).map_err(|e| ApiError::Store(e.into()))?;
    for (i, t) in bundle.tools.iter().enumerate() {
        check_shape(&t.input).map_err(|e| match e {
            ApiError::Store(StoreError::Validation(mut v)) => {
                for f in &mut v.errors {
                    f.field = format!("tools[{i}].{}", f.field);
                }
                ApiError::Store(StoreError::Validation(v))
            }
            other => other,
        })?;
    }
    ws.check_bundle(project_id, &mut bundle).await?;
    crate::bundle::check_full_access(&bundle, req.confirm_full_access)?;
    crate::bundle::check_sql_tools(&ws.store, project_id, &bundle).await?;
    let report = ws
        .store
        .import_bundle_parts(project_id, &bundle.parts(), req.on_conflict, false)
        .await?;
    ws.changes.notify(project_id);
    Ok(Json(report))
}

/// A `response_shape` must compile before it's saved.
pub(crate) fn check_shape(input: &ToolInput) -> ApiResult<()> {
    if let Some(expr) = input
        .response_shape
        .as_deref()
        .filter(|e| !e.trim().is_empty())
    {
        forge_exec_http::shape::check(expr).map_err(|m| {
            ApiError::Store(forge_core::ValidationErrors::single("response_shape", m).into())
        })?;
    }
    Ok(())
}

/// Replaces the project's curation and shaping settings.
async fn update_settings(
    ws: Workspace,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(settings): ApiJson<forge_core::ProjectSettings>,
) -> ApiResult<Json<Project>> {
    ws.check_write(Write::Settings(&settings))?;
    let project = ws.store.update_project_settings(id, &settings).await?;
    // Filters and tool_search change what agents see.
    ws.changes.notify(id);
    Ok(Json(project))
}

/// A database error for the test console.
fn sql_error_json(e: &SqlError) -> Value {
    match e {
        SqlError::InvalidArgs(v) => json!({
            "kind": "invalid_args", "message": v.to_string(), "fields": v.errors,
        }),
        SqlError::Rejected(m) => json!({ "kind": "rejected", "message": m }),
        SqlError::Config(m) => json!({ "kind": "config", "message": m }),
        SqlError::Connect(m) => json!({ "kind": "connect", "message": m }),
        SqlError::Timeout(_) => json!({ "kind": "timeout", "message": e.to_string() }),
        SqlError::Database(m) => json!({ "kind": "database", "message": m }),
        SqlError::TooManyRows { affected, max, .. } => json!({
            "kind": "too_many_rows", "message": e.to_string(), "affected_rows": affected, "max": max,
        }),
    }
}
