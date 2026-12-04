//! Small server-rendered pages for hosted sign-in and consent (hosted mode
//! has no web UI yet). Everything interpolated is escaped.

use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use crate::oauth_core::escape;

/// A page with the tenant's name in the heading. `body` is trusted HTML.
pub(crate) fn page(status: StatusCode, tenant_name: &str, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{title} · {tenant}</title>\
         <style>body{{font:15px/1.5 system-ui,sans-serif;max-width:34rem;margin:12vh auto;padding:0 1.5rem;color:#1f2933}}\
         .t{{color:#52606d;font-size:.85rem;text-transform:uppercase;letter-spacing:.05em}}\
         h1{{font-size:1.3rem;margin:.2rem 0 1rem}}dl{{display:grid;grid-template-columns:auto 1fr;gap:.3rem 1rem}}\
         dt{{color:#52606d}}button{{font:inherit;padding:.5rem 1.1rem;border-radius:6px;border:1px solid #9aa5b1;\
         background:#fff;cursor:pointer;margin-right:.5rem}}button.p{{background:#3b4cca;color:#fff;border-color:#3b4cca}}</style>\
         <p class=\"t\">{tenant}</p><h1>{title}</h1>{body}</html>",
        title = escape(title),
        tenant = escape(tenant_name),
    );
    let mut r = (status, Html(html)).into_response();
    let h = r.headers_mut();
    h.insert(CACHE_CONTROL, "no-store".parse().expect("static header"));
    // No scripts, no framing: the consent form can't be clickjacked.
    h.insert(
        CONTENT_SECURITY_POLICY,
        "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'"
            .parse()
            .expect("static header"),
    );
    r
}

/// A one-paragraph page.
pub(crate) fn message(status: StatusCode, tenant_name: &str, title: &str, text: &str) -> Response {
    page(
        status,
        tenant_name,
        title,
        &format!("<p>{}</p>", escape(text)),
    )
}

pub(crate) fn expired(tenant_name: &str) -> Response {
    message(
        StatusCode::BAD_REQUEST,
        tenant_name,
        "This link doesn't work",
        "This sign-in link has expired or was already used. Start again from your app.",
    )
}

pub(crate) fn no_access(tenant_name: &str) -> Response {
    message(
        StatusCode::FORBIDDEN,
        tenant_name,
        "No access",
        &format!(
            "You signed in, but you don't have access to {tenant_name}. Ask its administrator to add you."
        ),
    )
}

pub(crate) fn signed_in(tenant_name: &str) -> Response {
    message(
        StatusCode::OK,
        tenant_name,
        "You're signed in",
        &format!("You're signed in to {tenant_name}. You can close this tab."),
    )
}

pub(crate) fn internal(tenant_name: &str) -> Response {
    message(
        StatusCode::INTERNAL_SERVER_ERROR,
        tenant_name,
        "Something went wrong",
        "Something went wrong on our side. Try again in a moment.",
    )
}
