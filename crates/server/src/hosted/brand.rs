//! The operator's own brand: what each server remembers of it, and the
//! public image addresses. Its API is in [`super::brand_api`].

use std::collections::HashMap;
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
use forge_core::{palette, BrandImage, BrandTheme, Branding, InstallBranding, Tenant, TenantId};
use forge_store::{key_hash, BrandImageInfo, StoreError};
use serde::Deserialize;
use serde_json::{json, Value};

use super::pages::{Color, Look, Mark, Picture};
use super::resolve::{resolve_host, Resolved};
use super::HostedState;
use crate::oauth_core::escape;

/// How long a server may show an older brand than the database's.
pub const BRAND_TTL: Duration = Duration::from_secs(30);
/// What the install is called until the operator names it.
pub(crate) const DEFAULT_NAME: &str = "mcp-forge";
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

impl Brand {
    /// Whether the operator set anything.
    fn is_set(&self) -> bool {
        self.settings != InstallBranding::default() || !self.images.is_empty()
    }

    /// The product's name, and the software's own until there is one.
    pub fn name(&self) -> &str {
        self.settings
            .product_name
            .as_deref()
            .unwrap_or(DEFAULT_NAME)
    }

    fn color(&self) -> Color {
        self.settings
            .primary_color
            .clone()
            .map_or(Color::Standard, Color::Operator)
    }

    /// The look of the pages that are the operator's own.
    pub(crate) fn look(&self) -> Look {
        if self.unknown {
            return Look::bare("");
        }
        if !self.is_set() {
            return Look::forge();
        }
        let named = self.settings.product_name.is_some();
        Look {
            name: self.name().to_owned(),
            color: self.color(),
            logo: self.image_url(BrandImage::Logo),
            mark: if named { Mark::Letter } else { Mark::Forge },
            icon: Some(self.icon_url()),
            picture: match (
                self.image(BrandImage::Picture),
                self.image_url(BrandImage::Picture),
            ) {
                (Some(i), Some(url)) => Picture::Own {
                    url,
                    width: i.width,
                    height: i.height,
                },
                // The built-in one has "mcp-forge" drawn on it.
                _ if named => Picture::Nothing,
                _ => Picture::BuiltIn,
            },
            ..Look::forge()
        }
    }

    /// The look of `tenant`'s pages, served under `prefix`: its own if it
    /// has one, otherwise the operator's with the tenant's name beside it.
    pub(crate) fn tenant_look(
        &self,
        tenant: &Tenant,
        b: Branding,
        has_logo: bool,
        prefix: &str,
    ) -> Look {
        // Hiding the last line alone isn't a look once there is a name to
        // inherit. Without one it still keeps mcp-forge's mark away.
        let inherits = self.settings.product_name.is_some() || self.unknown;
        let only_hides = Branding {
            hide_powered_by: b.hide_powered_by && inherits,
            ..Branding::default()
        };
        let own = has_logo || b != only_hides;
        let powered_by = (!b.hide_powered_by && !self.unknown).then(|| self.name().to_owned());
        if own {
            return Look {
                name: b.product_name.unwrap_or_else(|| tenant.name.clone()),
                color: b.primary_color.map_or_else(|| self.color(), Color::Tenant),
                logo: has_logo.then(|| format!("{prefix}/branding/logo")),
                mark: Mark::Letter,
                icon: self.is_set().then(|| format!("{prefix}/branding/icon")),
                picture: Picture::Nothing,
                powered_by,
                own: true,
                ..Look::forge()
            };
        }
        let look = self.look();
        if self.unknown {
            look
        } else if self.settings.product_name.is_some() {
            Look {
                tenant: Some(tenant.name.clone()),
                ..look
            }
        } else {
            Look {
                name: tenant.name.clone(),
                powered_by,
                ..look
            }
        }
    }

    /// The icon of a tenant without a logo.
    pub(super) fn tenant_letter(&self, tenant: &Tenant, b: &Branding) -> String {
        drawn_icon(
            Some(b.product_name.as_ref().unwrap_or(&tenant.name)),
            b.primary_color
                .as_deref()
                .or(self.settings.primary_color.as_deref()),
        )
    }
}

/// The built web pages (dashboard and portal).
impl Brand {
    /// `look` as `ui/src/lib/brand.ts` reads it.
    pub(super) fn look_json(&self, look: &Look) -> Value {
        json!({
            "name": look.name,
            "tenant": look.tenant,
            // With a brand set, a missing logo is drawn as a letter, or not
            // at all when it can't be told whose page this is.
            "branded": (self.is_set() || self.unknown) && look.mark != Mark::Forge,
            "logo": look.logo,
            "icon": look.icon,
            "picture": match &look.picture {
                Picture::Own { url, .. } => Some(url),
                _ => None,
            },
            "primary": match &look.color {
                Color::Operator(c) | Color::Tenant(c) => Some(c),
                Color::Standard => None,
            },
            "theme": if look.own { BrandTheme::Choice } else { self.settings.theme },
            "powered_by": look.powered_by,
        })
    }

    /// Puts `look` in a built page. Without a brand the page stays as built.
    pub(super) fn dress(&self, html: &mut String, look: &Look) {
        if !self.is_set() && !self.unknown {
            return;
        }
        let title = match &look.tenant {
            Some(t) => format!("{t} · {}", look.name),
            None => look.name.clone(),
        };
        replace_between(html, "<title>", "</title>", &escape(&title));
        // Never the built page's own "M" beside someone else's name.
        let icon = look.icon.as_deref().unwrap_or("data:,");
        replace_between(html, "<link rel=\"icon\" href=\"", "\"", &escape(icon));
        let head = format!(
            "<meta name=\"forge-brand\" content=\"{}\">{}",
            escape(&self.look_json(look).to_string()),
            self.style(look)
        );
        if let Some(at) = html.find("</head>") {
            html.insert_str(at, &head);
        }
    }

    /// The operator's colours, and the page's ground under a fixed theme, so
    /// the first paint is right. `brand.ts` writes the same rules after a
    /// save. A tenant's own colour is worked out by the portal instead.
    fn style(&self, look: &Look) -> String {
        let own = look.own;
        let ours = match &look.color {
            Color::Operator(c) => Some(c),
            Color::Tenant(_) | Color::Standard => None,
        };
        let colors: String = ours
            .into_iter()
            .flat_map(|c| {
                [(":root", false), (".dark", true)].map(|(at, dark)| (at, palette(c, dark)))
            })
            .map(|(at, p)| {
                let (primary, on, link) = (p.primary, p.on_primary, p.link);
                format!(
                    "{at}{{--primary:{primary};--primary-foreground:{on};\
                     --sidebar-primary:{primary};--sidebar-primary-foreground:{on};\
                     --brand:{link};--ring:{link};--sidebar-ring:{link};--brand-tint:{}}}",
                    p.tint
                )
            })
            .collect();
        let ground = match self.settings.theme {
            BrandTheme::Light if !own => "<style>html{background:#fcfaf6}</style>",
            BrandTheme::Dark if !own => "<style>html{background:#171815}</style>",
            _ => "",
        };
        format!("<style id=\"forge-brand-style\">{colors}</style>{ground}")
    }
}

fn replace_between(html: &mut String, a: &str, b: &str, with: &str) {
    let Some(from) = html.find(a).map(|i| i + a.len()) else {
        return;
    };
    if let Some(len) = html[from..].find(b) {
        html.replace_range(from..from + len, with);
    }
}

/// The look of the pages that belong to no tenant.
pub(crate) async fn base_look(s: &HostedState) -> Look {
    s.brand.get(s).await.look()
}

fn version(svg: &str) -> String {
    key_hash(svg)[..16].to_owned()
}

/// An icon for an install or tenant without an image: the name's first
/// letter or number on a square, or the "M" without a name.
fn drawn_icon(name: Option<&str>, color: Option<&str>) -> String {
    let p = palette(color.filter(|_| name.is_some()).unwrap_or(PLAIN), false);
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

/// A tenant's own name (`None`: it uses the operator's), and when it was read.
type OwnName = (Option<Arc<str>>, Instant);

/// This server's memory of the operator's brand.
pub struct Brands {
    ttl: Duration,
    memory: Mutex<Memory>,
    /// Tenants' own names, for AI apps; `None` for one that inherits.
    names: Mutex<HashMap<TenantId, OwnName>>,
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
            names: Mutex::default(),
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

    /// What is remembered of a tenant's own name, if anything.
    pub(super) fn own_name(&self, tenant: TenantId) -> Option<Option<Arc<str>>> {
        let names = self.names.lock().expect("tenant names");
        let (name, at) = names.get(&tenant)?;
        (at.elapsed() < self.ttl).then(|| name.clone())
    }

    pub(super) fn remember_name(&self, tenant: TenantId, own: Option<Arc<str>>) {
        let mut names = self.names.lock().expect("tenant names");
        names.insert(tenant, (own, Instant::now()));
    }

    /// The tenant's branding was just changed here.
    pub(super) fn forget_name(&self, tenant: TenantId) {
        self.names.lock().expect("tenant names").remove(&tenant);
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
    let r = image(
        "image/svg+xml".into(),
        &version(&svg),
        &q.0,
        svg.into_bytes(),
    );
    inert(r)
}

/// A drawn SVG may load and run nothing.
pub(super) fn inert(mut r: Response) -> Response {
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
