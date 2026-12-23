//! Embedded web UI (`ui/dist`, built by `npm --prefix ui run build`).
//!
//! Release builds embed the files; debug builds read them from disk. If the UI
//! hasn't been built, `/` serves a short page explaining how to build it.

use axum::http::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../ui/dist"]
#[allow_missing = true]
struct Assets;

const CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; \
                   connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// The look of the server's own small pages (no SPA loaded): the app's
/// copper palette, light and dark. A macro so `concat!` can use it too.
macro_rules! page_css {
    () => {
        concat!(
            "<style>:root{--bg:#fcfaf6;--ink:#24241e;--sub:#595a51;--line:#ddd9d1;--muted:#f0ede6;--brand:#994520}",
            "@media (prefers-color-scheme:dark){:root{--bg:#171815;--ink:#f4f1e9;--sub:#b4b5af;--line:#393a36;--muted:#22231f;--brand:#ff9967}}",
            "body{font:14px/1.6 Inter,ui-sans-serif,system-ui,sans-serif;max-width:34rem;margin:14vh auto;padding:0 1.5rem;color:var(--ink);background:var(--bg)}",
            "h1{font-size:1.6rem;font-weight:600;letter-spacing:-.015em;margin:0 0 .75rem}p{color:var(--sub)}",
            "a{color:var(--brand);font-weight:500}code,pre{font-family:\"JetBrains Mono\",ui-monospace,monospace;font-size:12.5px}",
            "pre{background:var(--muted);border:1px solid var(--line);border-radius:6px;padding:.75rem 1rem;overflow:auto}</style>"
        )
    };
}

/// Splice into a `format!` with `{}`.
pub(crate) const PAGE_CSS: &str = page_css!();

const NOT_BUILT: &str = concat!(
    "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>The web UI isn't built</title>",
    page_css!(),
    "<h1>The web UI isn't built</h1><p>Build it, then rebuild the binary:</p>",
    "<pre>npm --prefix ui ci\nnpm --prefix ui run build\ncargo build</pre>",
    "<p>The REST API (<code>/api</code>) and MCP endpoints (<code>/mcp/&lt;slug&gt;</code>) work without it.</p>"
);

pub async fn serve(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match Assets::get(path) {
        Some(file) => {
            let mime = file.metadata.mimetype().to_owned();
            // Vite fingerprints everything under assets/, so it can be cached forever.
            let cache = if path.starts_with("assets/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            with_headers(file.data.into_owned(), &mime, cache, StatusCode::OK)
        }
        None if path == "index.html" => with_headers(
            NOT_BUILT.as_bytes().to_vec(),
            "text/html; charset=utf-8",
            "no-cache",
            StatusCode::OK,
        ),
        None => dashboard_404(&method, &uri, &headers, "", |_| {}).unwrap_or_else(|| {
            with_headers(
                b"not found".to_vec(),
                "text/plain; charset=utf-8",
                "no-cache",
                StatusCode::NOT_FOUND,
            )
        }),
    }
}

fn accepts_html(headers: &HeaderMap) -> bool {
    headers
        .get_all(ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|value| {
            value.split(',').any(|item| {
                let mut parts = item.split(';').map(str::trim);
                parts
                    .next()
                    .is_some_and(|mime| mime.eq_ignore_ascii_case("text/html"))
                    && parts
                        .filter_map(|part| part.split_once('='))
                        .all(|(name, value)| {
                            !name.trim().eq_ignore_ascii_case("q")
                                || value
                                    .trim()
                                    .parse::<f32>()
                                    .is_ok_and(|q| q > 0.0 && q <= 1.0)
                        })
            })
        })
}

/// Only dashboard navigations get a shell (`finish` has the last word on it). Protocol and asset misses retain
/// the deployment's usual response even when opened directly in a browser.
pub(crate) fn dashboard_404(
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    mode: &str,
    finish: impl FnOnce(&mut String),
) -> Option<Response> {
    let path = uri.path().trim_start_matches('/');
    if !matches!(*method, Method::GET | Method::HEAD)
        || headers
            .get("sec-fetch-mode")
            .is_some_and(|mode| mode != "navigate")
        || !accepts_html(headers)
        || matches!(
            path.split('/').next()?,
            "api"
                | "operator"
                | "mcp"
                | "oauth"
                | ".well-known"
                | "assets"
                | "favicon.ico"
                | "portal"
                | "portal.html"
                | "t"
                | "auth"
                | "brand"
                | "branding"
                | "internal"
                | "healthz"
                | "livez"
                | "metrics"
        )
    {
        return None;
    }
    // Vite builds index.html with root-relative /assets/ URLs.
    let (body, _) = file("index.html")?;
    let mut html = String::from_utf8(body).ok()?;
    let at = html.find("</head>")?;
    html.insert_str(at, "<meta name=\"forge-not-found\" content=\"1\">");
    html.insert_str(at, mode);
    finish(&mut html);
    Some(with_headers(
        html.into_bytes(),
        "text/html; charset=utf-8",
        "no-store",
        StatusCode::NOT_FOUND,
    ))
}

/// A built UI file and its MIME type.
pub(crate) fn file(path: &str) -> Option<(Vec<u8>, String)> {
    Assets::get(path).map(|f| (f.data.into_owned(), f.metadata.mimetype().to_owned()))
}

pub(crate) fn with_headers(
    body: Vec<u8>,
    mime: &str,
    cache: &'static str,
    status: StatusCode,
) -> Response {
    let mut resp = (status, body).into_response();
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(mime) {
        h.insert(CONTENT_TYPE, v);
    }
    h.insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert("content-security-policy", HeaderValue::from_static(CSP));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    resp
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use axum::response::Response;

    async fn html(res: Response) -> String {
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }

    /// The server's own small pages share the app's look in both themes.
    #[tokio::test]
    async fn standalone_pages_use_the_app_tokens() {
        let pages = [
            html(crate::oauth::problem(StatusCode::BAD_REQUEST, "nope", "/")).await,
            html(crate::oauth_core::problem_page("nope")).await,
            super::NOT_BUILT.to_string(),
        ];
        for p in pages {
            assert!(p.contains("prefers-color-scheme:dark"), "{p}");
            assert!(p.contains("Inter,"), "{p}");
            assert!(!p.contains("#1f2933") && !p.contains("gradient("), "{p}");
        }
    }
}
