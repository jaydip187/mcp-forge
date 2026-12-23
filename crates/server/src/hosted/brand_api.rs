//! The operator API for this install's own name, logo and look.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{get, put, MethodRouter};
use axum::{Json, Router};
use forge_core::{check_brand_image, BrandImage, InstallBranding};
use serde_json::{json, Map, Value};

use super::brand::{read, Brand};
use super::operator_api::{OpError, OpResult, Operator};
use super::HostedState;

const SCOPE: &str = "branding:write";

pub fn operator_router() -> Router<HostedState> {
    Router::new()
        .route("/branding", get(show).put(save).delete(reset))
        .route(
            "/branding/logo",
            image_routes(BrandImage::Logo, put(put_logo).delete(delete_logo)),
        )
        .route(
            "/branding/icon",
            image_routes(BrandImage::Icon, put(put_icon).delete(delete_icon)),
        )
        .route(
            "/branding/picture",
            image_routes(BrandImage::Picture, put(put_picture).delete(delete_picture)),
        )
}

/// An upload over the limit is refused without holding all of it.
fn image_routes(kind: BrandImage, r: MethodRouter<HostedState>) -> MethodRouter<HostedState> {
    r.layer(DefaultBodyLimit::max(kind.max_bytes() + 1))
}

fn describe(b: &Brand) -> Value {
    let images: Map<String, Value> = BrandImage::ALL
        .into_iter()
        .map(|kind| {
            let image = b.image(kind).map(|i| {
                json!({
                    "url": b.image_url(kind),
                    "content_type": i.content_type,
                    "width": i.width,
                    "height": i.height,
                    "size": i.size,
                    "version": i.version,
                })
            });
            (kind.as_str().to_owned(), json!(image))
        })
        .collect();
    json!({
        "product_name": b.settings.product_name,
        "primary_color": b.settings.primary_color,
        "theme": b.settings.theme,
        "images": images,
    })
}

/// The answer to every change: the brand as it now is.
async fn changed(s: &HostedState) -> OpResult<Json<Value>> {
    s.brand.forget();
    Ok(Json(describe(&read(s).await?)))
}

async fn show(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    op.need(SCOPE)?;
    Ok(Json(describe(&read(&s).await?)))
}

async fn save(
    op: Operator,
    State(s): State<HostedState>,
    Json(b): Json<InstallBranding>,
) -> OpResult<Json<Value>> {
    op.need(SCOPE)?;
    let b = b.normalized()?;
    s.store.operator().put_install_branding(&b).await?;
    changed(&s).await
}

async fn reset(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    op.need(SCOPE)?;
    s.store.operator().reset_install_branding().await?;
    changed(&s).await
}

type Upload = Result<Bytes, BytesRejection>;

async fn put_image(
    op: &Operator,
    s: &HostedState,
    kind: BrandImage,
    body: Upload,
) -> OpResult<Json<Value>> {
    op.need(SCOPE)?;
    let bytes = match body {
        Ok(b) => b,
        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => return Err(kind.too_big().into()),
        Err(e) => return Err(OpError::BadRequest(e.body_text())),
    };
    let info = check_brand_image(kind, &bytes)?;
    s.store
        .operator()
        .put_brand_image(kind, &info, &bytes)
        .await?;
    changed(s).await
}

async fn delete_image(op: &Operator, s: &HostedState, kind: BrandImage) -> OpResult<Json<Value>> {
    op.need(SCOPE)?;
    s.store.operator().delete_brand_image(kind).await?;
    changed(s).await
}

async fn put_logo(op: Operator, State(s): State<HostedState>, b: Upload) -> OpResult<Json<Value>> {
    put_image(&op, &s, BrandImage::Logo, b).await
}

async fn put_icon(op: Operator, State(s): State<HostedState>, b: Upload) -> OpResult<Json<Value>> {
    put_image(&op, &s, BrandImage::Icon, b).await
}

async fn put_picture(
    op: Operator,
    State(s): State<HostedState>,
    b: Upload,
) -> OpResult<Json<Value>> {
    put_image(&op, &s, BrandImage::Picture, b).await
}

async fn delete_logo(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    delete_image(&op, &s, BrandImage::Logo).await
}

async fn delete_icon(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    delete_image(&op, &s, BrandImage::Icon).await
}

async fn delete_picture(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    delete_image(&op, &s, BrandImage::Picture).await
}
