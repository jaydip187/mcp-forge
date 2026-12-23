//! The tenant portal (`{site}/`) and operator console (`{base}/`)
//! pages and their built assets, when `MCP_FORGE_UI` turns them on. Both
//! are single pages with hash routing, so only these paths are served.
//! The console is the mcp-forge app itself (`index.html`), marked so it
//! starts in operator mode.

use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, HOST, LOCATION};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use super::resolve::{resolve_tenant, Resolved};
use super::{error, HostedState};
use crate::assets;

pub fn router() -> Router<HostedState> {
    Router::new()
        .route("/", get(root))
        .route("/t/{tenant}", get(portal_path))
        .route("/t/{tenant}/", get(portal_path))
        .route("/console", get(legacy_console))
        .route("/operator/login", get(operator_sign_in))
        .route("/operator/forgot-password", get(operator_sign_in))
        .route("/assets/{*file}", get(asset))
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not_found", "no such endpoint")
}

fn host(headers: &HeaderMap) -> &str {
    headers
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
}

/// Tells the app (`index.html`) to start in operator mode.
const OPERATOR_MARKER: &str = "<meta name=\"forge-mode\" content=\"operator\">";

pub(super) async fn fallback(
    State(s): State<HostedState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if s.cfg.console
        && resolve_tenant(host(&headers), uri.path(), &s.cfg.base_domain) == Resolved::Base
    {
        if let Some(page) = assets::dashboard_404(&method, &uri, &headers, OPERATOR_MARKER) {
            return page;
        }
    }
    not_found()
}

/// A built page with the site's path prefix filled in, and `head` added
/// at the end of its `<head>`.
fn page(file: &str, base: &str, head: &str) -> Response {
    let Some((body, _)) = assets::file(file) else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "ui_not_built",
            "the web UI isn't built into this binary (npm --prefix ui run build)",
        );
    };
    let mut html = String::from_utf8_lossy(&body).replace(
        "<meta name=\"forge-base\" content=\"\">",
        &format!("<meta name=\"forge-base\" content=\"{base}\">"),
    );
    if !head.is_empty() {
        if let Some(at) = html.find("</head>") {
            html.insert_str(at, head);
        }
    }
    let mut r = assets::with_headers(
        html.into_bytes(),
        "text/html; charset=utf-8",
        "no-store",
        StatusCode::OK,
    );
    r.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn redirect(location: &str) -> Response {
    (
        StatusCode::FOUND,
        [(LOCATION, location), (CACHE_CONTROL, "no-store")],
    )
        .into_response()
}

async fn root(State(s): State<HostedState>, headers: HeaderMap) -> Response {
    match super::resolve::resolve_host(&s, host(&headers), "/").await {
        Resolved::Base if s.cfg.console => page("index.html", "", OPERATOR_MARKER),
        // Portal-only upgrades retain their old landing page. The built-in
        // home is for operators and has no portal to redirect to.
        Resolved::Base => match &s.cfg.default_tenant {
            Some(t) if s.cfg.portal && !s.cfg.home_builtin => redirect(&format!("/t/{t}/")),
            _ => redirect("/login"),
        },
        _ if !s.cfg.portal => not_found(),
        r @ (Resolved::Subdomain(_) | Resolved::Custom { .. }) => {
            let (slug, on_subdomain) = match r {
                Resolved::Subdomain(slug) => (slug, true),
                Resolved::Custom { slug, .. } => (slug, false),
                _ => unreachable!(),
            };
            match super::mcp::active_tenant_on(&s, &slug, on_subdomain).await {
                Ok(_) => page("portal.html", "", ""),
                Err(r) => *r,
            }
        }
        _ => not_found(),
    }
}

/// Keeps a page light from its first paint, before the app starts.
const LIGHT: &str = "<style>html{background:#fcfaf6!important}</style>";

/// The operators' own sign-in pages, parts of the dashboard app.
async fn operator_sign_in(State(s): State<HostedState>, headers: HeaderMap) -> Response {
    if !s.cfg.console || resolve_tenant(host(&headers), "/", &s.cfg.base_domain) != Resolved::Base {
        return not_found();
    }
    page("index.html", "", &format!("{OPERATOR_MARKER}{LIGHT}"))
}

async fn portal_path(
    State(s): State<HostedState>,
    headers: HeaderMap,
    Path(tenant): Path<String>,
) -> Response {
    if !s.cfg.portal {
        return not_found();
    }
    let uri = format!("/t/{tenant}/");
    match resolve_tenant(host(&headers), &uri, &s.cfg.base_domain) {
        Resolved::Path(slug) if slug == tenant => {
            match super::mcp::active_tenant(&s, &slug).await {
                // Slugs are [a-z0-9-], safe inside the attribute.
                Ok(t) => page("portal.html", &format!("/t/{}", t.slug), ""),
                Err(r) => *r,
            }
        }
        _ => not_found(),
    }
}

async fn legacy_console(State(s): State<HostedState>, headers: HeaderMap, uri: Uri) -> Response {
    if !s.cfg.console
        || resolve_tenant(host(&headers), "/console", &s.cfg.base_domain) != Resolved::Base
    {
        return not_found();
    }
    // Leave out the fragment so browsers retain the bookmarked hash route.
    match uri.query() {
        Some(query) => redirect(&format!("/?{query}")),
        None => redirect("/"),
    }
}

async fn asset(State(s): State<HostedState>, uri: Uri) -> Response {
    if !s.cfg.portal && !s.cfg.console {
        return not_found();
    }
    let path = uri.path().trim_start_matches('/');
    match assets::file(path) {
        Some((body, mime)) => assets::with_headers(
            body,
            &mime,
            "public, max-age=31536000, immutable",
            StatusCode::OK,
        ),
        None => not_found().into_response(),
    }
}
