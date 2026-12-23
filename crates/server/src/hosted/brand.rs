//! The operator's own brand: what each server remembers of it, and the
//! public image addresses. Its API is in [`super::brand_api`].

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use forge_core::{palette, BrandImage, InstallBranding};
use forge_store::{key_hash, BrandImageInfo, StoreError};
use serde::Deserialize;

use super::resolve::{resolve_host, Resolved};
use super::HostedState;
use crate::oauth_core::escape;

/// How long a server may show an older brand than the database's.
pub const BRAND_TTL: Duration = Duration::from_secs(30);
/// The square behind a letter when no main colour is set.
const PLAIN: &str = "#994520";

/// The operator's settings and which images exist.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Brand {
    pub settings: InstallBranding,
    pub images: Vec<BrandImageInfo>,
    /// The database has never answered: say nothing about whose install
    /// this is.
    pub unknown: bool,
}

impl Brand {
    pub fn image(&self, kind: BrandImage) -> Option<&BrandImageInfo> {
        self.images.iter().find(|i| i.kind == kind)
    }

    pub fn image_url(&self, kind: BrandImage) -> Option<String> {
        self.image(kind)
            .map(|i| format!("/brand/{}?v={}", kind.as_str(), i.version))
    }

    /// The image that serves as the browser icon: the one chosen for it, or
    /// a square logo.
    fn icon_image(&self) -> Option<&BrandImageInfo> {
        self.image(BrandImage::Icon)
            .or_else(|| self.image(BrandImage::Logo).filter(|i| i.width == i.height))
    }

    fn drawn_icon(&self) -> String {
        drawn_icon(
            self.settings.product_name.as_deref(),
            self.settings.primary_color.as_deref(),
        )
    }

    fn icon_version(&self) -> String {
        match self.icon_image() {
            Some(i) => i.version.clone(),
            None => version(&self.drawn_icon()),
        }
    }

    pub fn icon_url(&self) -> String {
        format!("/brand/icon?v={}", self.icon_version())
    }
}

fn version(svg: &str) -> String {
    key_hash(svg)[..16].to_owned()
}

/// An icon for an install or tenant without an image: the name's first
/// letter or number on a square, or the "M" without a name.
fn drawn_icon(name: Option<&str>, color: Option<&str>) -> String {
    let p = palette(color.unwrap_or(PLAIN), false);
    let (fill, on) = (p.primary, p.on_primary);
    let mark = match name {
        None => format!(
            "<path d=\"M9 22V10l7 7 7-7v12\" fill=\"none\" stroke=\"{on}\" stroke-width=\"3\" \
             stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
        ),
        Some(n) => n
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| {
                format!(
                    "<text x=\"16\" y=\"16\" dy=\".35em\" text-anchor=\"middle\" \
                     font-family=\"system-ui,sans-serif\" font-size=\"18\" font-weight=\"600\" \
                     fill=\"{on}\">{}</text>",
                    escape(&c.to_uppercase().to_string())
                )
            })
            .unwrap_or_default(),
    };
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 32 32\">\
         <rect width=\"32\" height=\"32\" rx=\"7\" fill=\"{fill}\"/>{mark}</svg>"
    )
}

#[derive(Default)]
struct Memory {
    known: Option<(Arc<Brand>, Instant)>,
    stale: bool,
    /// Counts saves, so a read that began before one isn't kept after it.
    saves: u64,
}

/// This server's memory of the operator's brand.
pub struct Brands {
    ttl: Duration,
    memory: Mutex<Memory>,
}

impl Default for Brands {
    fn default() -> Self {
        Self::with_ttl(BRAND_TTL)
    }
}

impl Brands {
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            memory: Mutex::default(),
        }
    }

    /// The brand, at most `ttl` old. While the database can't be read, the
    /// last one known.
    pub async fn get(&self, s: &HostedState) -> Arc<Brand> {
        let saves = {
            let m = self.memory.lock().expect("brand memory");
            if let Some((b, at)) = &m.known {
                if !m.stale && at.elapsed() < self.ttl {
                    return b.clone();
                }
            }
            m.saves
        };
        let read = read(s).await;
        let mut m = self.memory.lock().expect("brand memory");
        match read {
            Ok(b) => {
                let b = Arc::new(b);
                if m.saves == saves {
                    m.known = Some((b.clone(), Instant::now()));
                    m.stale = false;
                }
                b
            }
            Err(e) => {
                tracing::error!(error = %e, "reading the operator's branding");
                m.known.as_ref().map_or_else(
                    || {
                        Arc::new(Brand {
                            unknown: true,
                            ..Brand::default()
                        })
                    },
                    |(b, _)| b.clone(),
                )
            }
        }
    }

    /// Reads the brand again next time: it was just changed here.
    pub fn forget(&self) {
        let mut m = self.memory.lock().expect("brand memory");
        m.stale = true;
        m.saves += 1;
    }
}

/// The brand as the database has it now.
pub(super) async fn read(s: &HostedState) -> Result<Brand, StoreError> {
    let (settings, images) = s.store.operator().install_branding().await?;
    Ok(Brand {
        settings,
        images,
        unknown: false,
    })
}

// ---- public, on the base address and verified domains ---------------------------

pub fn public_router() -> Router<HostedState> {
    Router::new()
        .route("/brand/logo", get(logo))
        .route("/brand/icon", get(icon))
        .route("/brand/picture", get(picture))
}

#[derive(Deserialize)]
struct Version {
    v: Option<String>,
}

async fn logo(State(s): State<HostedState>, h: HeaderMap, q: Query<Version>) -> Response {
    stored(&s, &h, q.0, BrandImage::Logo).await
}

async fn picture(State(s): State<HostedState>, h: HeaderMap, q: Query<Version>) -> Response {
    stored(&s, &h, q.0, BrandImage::Picture).await
}

async fn stored(s: &HostedState, h: &HeaderMap, asked: Version, kind: BrandImage) -> Response {
    if !served_on(s, h).await {
        return none();
    }
    match s.store.operator().brand_image(kind).await {
        Ok(Some((i, bytes))) => image(i.content_type, &i.version, &asked, bytes),
        Ok(None) => none(),
        Err(e) => failed(&e),
    }
}

async fn icon(State(s): State<HostedState>, h: HeaderMap, q: Query<Version>) -> Response {
    if !served_on(&s, &h).await {
        return none();
    }
    let brand = match read(&s).await {
        Ok(b) => b,
        Err(e) => return failed(&e),
    };
    if let Some(kind) = brand.icon_image().map(|i| i.kind) {
        // Removed in between: draw one instead.
        match s.store.operator().brand_image(kind).await {
            Ok(Some((i, bytes))) => return image(i.content_type, &i.version, &q.0, bytes),
            Ok(None) => {}
            Err(e) => return failed(&e),
        }
    }
    let svg = brand.drawn_icon();
    let mut r = image(
        "image/svg+xml".into(),
        &version(&svg),
        &q.0,
        svg.into_bytes(),
    );
    r.headers_mut().insert(
        CONTENT_SECURITY_POLICY,
        axum::http::HeaderValue::from_static("default-src 'none'"),
    );
    r
}

/// Whether the request is for the base address or a tenant's own domain.
async fn served_on(s: &HostedState, h: &HeaderMap) -> bool {
    let host = h.get(HOST).and_then(|v| v.to_str().ok());
    !matches!(
        resolve_host(s, host.unwrap_or_default(), "/brand").await,
        Resolved::Unknown
    )
}

/// The image, kept for good only under the version it really has.
fn image(content_type: String, version: &str, asked: &Version, bytes: Vec<u8>) -> Response {
    let cache = if asked.v.as_deref() == Some(version) {
        "public, max-age=31536000, immutable"
    } else {
        "no-store"
    };
    (
        [
            (CONTENT_TYPE, content_type),
            (CACHE_CONTROL, cache.to_owned()),
            (X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        bytes,
    )
        .into_response()
}

fn none() -> Response {
    super::error(StatusCode::NOT_FOUND, "not_found", "no such image")
}

fn failed(e: &StoreError) -> Response {
    tracing::error!(error = %e, "reading an operator branding image");
    super::error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "internal error",
    )
}
