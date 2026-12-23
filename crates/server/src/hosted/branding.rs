//! Tenant branding (Phase 6b): a product name, colours and a logo used by
//! the portal and the sign-in and consent pages. The operator alone may
//! hide "Powered by mcp-forge".

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use forge_core::{logo_type, Branding, Tenant, ValidationErrors, MAX_LOGO_BYTES};
use forge_store::TenantStore;
use serde_json::{json, Value};

use super::operator_api::{tenant, OpResult, Operator};
use super::pages::{Look, Mark};
use super::portal_api::{Portal, PortalError, PortalResult};
use super::signin::Site;
use super::HostedState;

fn describe(b: &Branding, has_logo: bool) -> Value {
    json!({
        "product_name": b.product_name,
        "primary_color": b.primary_color,
        "accent_color": b.accent_color,
        "hide_powered_by": b.hide_powered_by,
        "has_logo": has_logo,
    })
}

/// How `site`'s pages look (see [`super::brand::Brand::tenant_look`]).
pub(crate) async fn look(s: &HostedState, site: &Site) -> Look {
    look_at(s, &site.tenant, &site.prefix()).await
}

/// [`look`] for `tenant`'s pages served under `prefix`.
pub(crate) async fn look_at(s: &HostedState, tenant: &Tenant, prefix: &str) -> Look {
    match s.store.tenant(tenant.id).branding().await {
        Ok((b, has_logo)) => {
            let brand = s.brand.get(s).await;
            brand.tenant_look(tenant, b, has_logo, prefix)
        }
        // It may have a look of its own: name nobody else.
        Err(e) => {
            tracing::error!(error = %e, "reading tenant branding");
            Look::bare(&tenant.name)
        }
    }
}

/// What AI apps call `tenant`'s servers: its own name when it has its own
/// look, else the operator's. `None` until the operator has one.
pub(super) async fn server_name(s: &HostedState, tenant: &Tenant) -> Option<Arc<str>> {
    let brand = s.brand.get(s).await;
    if brand.unknown {
        return Some(tenant.name.as_str().into());
    }
    let product = brand.settings.product_name.as_deref()?;
    if let Some(own) = s.brand.own_name(tenant.id) {
        return Some(own.unwrap_or_else(|| product.into()));
    }
    let look = look_at(s, tenant, "").await;
    // A bare look means its branding couldn't be read: ask again next time.
    if look.mark == Mark::Nothing {
        return Some(look.name.into());
    }
    let own: Option<Arc<str>> = look.own.then(|| look.name.into());
    s.brand.remember_name(tenant.id, own.clone());
    Some(own.unwrap_or_else(|| product.into()))
}

/// Whether the tenant set anything here, if only to hide the last line.
pub(super) async fn sets_anything(s: &HostedState, tenant: &Tenant) -> bool {
    match s.store.tenant(tenant.id).branding().await {
        Ok((b, has_logo)) => has_logo || b != Branding::default(),
        Err(e) => {
            tracing::error!(error = %e, "reading tenant branding");
            false
        }
    }
}

async fn put_core(ts: &TenantStore, b: Branding) -> Result<Value, super::operator_api::OpError> {
    let b = b.normalized()?;
    ts.put_branding(&b).await?;
    let (b, has_logo) = ts.branding().await?;
    Ok(describe(&b, has_logo))
}

async fn put_logo_core(ts: &TenantStore, bytes: &[u8]) -> Result<(), super::operator_api::OpError> {
    if bytes.len() > MAX_LOGO_BYTES {
        return Err(ValidationErrors::single("logo", "must be at most 256 KiB").into());
    }
    let Some(ct) = logo_type(bytes) else {
        return Err(ValidationErrors::single("logo", "must be a PNG or WebP image").into());
    };
    ts.put_logo(ct, bytes).await?;
    Ok(())
}

// ---- public, on tenant hosts -----------------------------------------------------

pub fn public_router() -> Router<HostedState> {
    let mut r = Router::new();
    for prefix in ["", "/t/{tenant}"] {
        r = r
            .route(&format!("{prefix}/api/branding"), get(public_branding))
            .route(&format!("{prefix}/branding/logo"), get(public_logo))
            .route(&format!("{prefix}/branding/icon"), get(public_icon));
    }
    r
}

async fn public_branding(State(s): State<HostedState>, site: Site) -> Response {
    match s.store.tenant(site.tenant.id).branding().await {
        Ok((b, has_logo)) => {
            let brand = s.brand.get(&s).await;
            let look = brand.tenant_look(&site.tenant, b.clone(), has_logo, &site.prefix());
            Json(json!({
                "name": site.tenant.name,
                "product_name": b.product_name,
                "primary_color": b.primary_color,
                "accent_color": b.accent_color,
                "hide_powered_by": b.hide_powered_by,
                "logo_url": has_logo.then(|| format!("{}/branding/logo", site.origin(&s))),
                // What the portal shows: the tenant's own look or the operator's.
                "effective": brand.look_json(&look),
            }))
            .into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "reading tenant branding");
            super::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
        }
    }
}

async fn public_logo(State(s): State<HostedState>, site: Site) -> Response {
    match s.store.tenant(site.tenant.id).logo().await {
        Ok(Some(l)) => served(l.content_type, l.bytes),
        Ok(None) => super::error(StatusCode::NOT_FOUND, "not_found", "no logo"),
        Err(e) => failed(&e),
    }
}

/// The tenant's browser icon: its logo, else its letter.
async fn public_icon(State(s): State<HostedState>, site: Site) -> Response {
    let ts = s.store.tenant(site.tenant.id);
    match ts.logo().await {
        Ok(Some(l)) => return served(l.content_type, l.bytes),
        Ok(None) => {}
        Err(e) => return failed(&e),
    }
    match ts.branding().await {
        Ok((b, _)) => {
            let svg = s.brand.get(&s).await.tenant_letter(&site.tenant, &b);
            super::brand::inert(served("image/svg+xml".into(), svg.into_bytes()))
        }
        Err(e) => failed(&e),
    }
}

fn served(content_type: String, bytes: Vec<u8>) -> Response {
    (
        [
            (CONTENT_TYPE, content_type),
            (X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (CACHE_CONTROL, "public, max-age=300".to_owned()),
        ],
        bytes,
    )
        .into_response()
}

fn failed(e: &forge_store::StoreError) -> Response {
    tracing::error!(error = %e, "reading a tenant's logo or branding");
    super::error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "internal error",
    )
}

// ---- operator --------------------------------------------------------------------

pub fn operator_router() -> Router<HostedState> {
    Router::new()
        .route("/tenants/{tenant}/branding", get(op_get).put(op_put))
        .route(
            "/tenants/{tenant}/branding/logo",
            put(op_put_logo).delete(op_delete_logo),
        )
}

async fn op_get(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let t = tenant(&s, &t).await?;
    let (b, has_logo) = s.store.tenant(t.id).branding().await?;
    Ok(Json(describe(&b, has_logo)))
}

async fn op_put(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
    Json(b): Json<Branding>,
) -> OpResult<Json<Value>> {
    op.need("tenants:write")?;
    let t = tenant(&s, &t).await?;
    let v = put_core(&s.store.tenant(t.id), b).await?;
    s.brand.forget_name(t.id);
    Ok(Json(v))
}

async fn op_put_logo(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
    bytes: Bytes,
) -> OpResult<StatusCode> {
    op.need("tenants:write")?;
    let t = tenant(&s, &t).await?;
    put_logo_core(&s.store.tenant(t.id), &bytes).await?;
    s.brand.forget_name(t.id);
    Ok(StatusCode::NO_CONTENT)
}

async fn op_delete_logo(
    op: Operator,
    State(s): State<HostedState>,
    Path(t): Path<String>,
) -> OpResult<StatusCode> {
    op.need("tenants:write")?;
    let t = tenant(&s, &t).await?;
    s.store.tenant(t.id).delete_logo().await?;
    s.brand.forget_name(t.id);
    Ok(StatusCode::NO_CONTENT)
}

// ---- portal (admins) -------------------------------------------------------------

pub fn portal_router() -> Router<HostedState> {
    let mut r = Router::new();
    for prefix in ["", "/t/{tenant}"] {
        let p = format!("{prefix}/portal/api");
        r = r
            .route(&format!("{p}/branding"), get(p_get).put(p_put))
            .route(
                &format!("{p}/branding/logo"),
                put(p_put_logo).delete(p_delete_logo),
            );
    }
    r
}

async fn p_get(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    p.admin()?;
    let (b, has_logo) = p.store(&s).branding().await?;
    Ok(Json(describe(&b, has_logo)))
}

async fn p_put(
    State(s): State<HostedState>,
    p: Portal,
    Json(v): Json<Value>,
) -> PortalResult<Json<Value>> {
    p.admin()?;
    p.write()?;
    // Hiding "Powered by mcp-forge" is the operator's call.
    if v.get("hide_powered_by").is_some() {
        return Err(PortalError::Forbidden);
    }
    let mut b: Branding = serde_json::from_value(v).map_err(|e| {
        super::operator_api::OpError::from(ValidationErrors::single("branding", e.to_string()))
    })?;
    let ts = p.store(&s);
    b.hide_powered_by = ts.branding().await?.0.hide_powered_by;
    let v = put_core(&ts, b).await?;
    s.brand.forget_name(p.site.tenant.id);
    Ok(Json(v))
}

async fn p_put_logo(
    State(s): State<HostedState>,
    p: Portal,
    bytes: Bytes,
) -> PortalResult<StatusCode> {
    p.admin()?;
    p.write()?;
    put_logo_core(&p.store(&s), &bytes).await?;
    s.brand.forget_name(p.site.tenant.id);
    Ok(StatusCode::NO_CONTENT)
}

async fn p_delete_logo(State(s): State<HostedState>, p: Portal) -> PortalResult<StatusCode> {
    p.admin()?;
    p.write()?;
    p.store(&s).delete_logo().await?;
    s.brand.forget_name(p.site.tenant.id);
    Ok(StatusCode::NO_CONTENT)
}
