//! Small server-rendered pages for hosted sign-in and consent (hosted mode
//! has no web UI yet). Everything interpolated is escaped.

use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use crate::oauth_core::escape;

/// How a tenant's pages look: its (product) name, colour, logo, and
/// whether "Powered by mcp-forge" is shown.
#[derive(Debug, Clone)]
pub(crate) struct Look {
    pub name: String,
    /// `#rrggbb` (validated when stored).
    pub primary: Option<String>,
    /// Same-origin path of the logo.
    pub logo: Option<String>,
    pub powered_by: bool,
}

impl From<&str> for Look {
    fn from(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            primary: None,
            logo: None,
            powered_by: true,
        }
    }
}

impl From<&String> for Look {
    fn from(name: &String) -> Self {
        name.as_str().into()
    }
}

impl From<&Look> for Look {
    fn from(l: &Look) -> Self {
        l.clone()
    }
}

/// Button text for a `#rrggbb` background: white or a dark ink, whichever
/// has the higher WCAG contrast (the portal makes the same choice).
fn text_on(bg: &str) -> &'static str {
    fn lin(hex: &str) -> f64 {
        let c = f64::from(u8::from_str_radix(hex, 16).unwrap_or(0)) / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    fn luminance(h: &str) -> f64 {
        0.2126 * lin(&h[1..3]) + 0.7152 * lin(&h[3..5]) + 0.0722 * lin(&h[5..7])
    }
    let l = luminance(bg);
    let on_white = 1.05 / (l + 0.05);
    let on_dark = (l + 0.05) / (luminance("#1b1500") + 0.05);
    if on_white >= on_dark {
        "#fff"
    } else {
        "#1b1500"
    }
}

/// A page with the tenant's name (or product name and logo) in the
/// heading. `body` is trusted HTML.
pub(crate) fn page(status: StatusCode, look: impl Into<Look>, title: &str, body: &str) -> Response {
    let look = look.into();
    let primary = look
        .primary
        .as_deref()
        .filter(|c| {
            c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit())
        })
        .unwrap_or("#3b4cca");
    let logo = look
        .logo
        .as_deref()
        .map(|src| format!("<img src=\"{}\" alt=\"\" height=\"28\">", escape(src)))
        .unwrap_or_default();
    let footer = if look.powered_by {
        "<p class=\"f\">Powered by mcp-forge</p>"
    } else {
        ""
    };
    let html = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">         <title>{title} · {tenant}</title>         <style>body{{font:15px/1.5 system-ui,sans-serif;max-width:34rem;margin:12vh auto;padding:0 1.5rem;color:#1f2933}}         .t{{color:#52606d;font-size:.85rem;text-transform:uppercase;letter-spacing:.05em;display:flex;align-items:center;gap:.6rem}}         h1{{font-size:1.3rem;margin:.2rem 0 1rem}}dl{{display:grid;grid-template-columns:auto 1fr;gap:.3rem 1rem}}         dt{{color:#52606d}}button{{font:inherit;padding:.5rem 1.1rem;border-radius:6px;border:1px solid #9aa5b1;         background:#fff;cursor:pointer;margin-right:.5rem}}button.p{{background:{primary};color:{on_primary};border-color:{primary}}}         .f{{margin-top:3rem;color:#9aa5b1;font-size:.8rem}}</style>         <p class=\"t\">{logo}{tenant}</p><h1>{title}</h1>{body}{footer}</html>",
        title = escape(title),
        tenant = escape(&look.name),
        primary = escape(primary),
        on_primary = text_on(primary),
    );
    let mut r = (status, Html(html)).into_response();
    let h = r.headers_mut();
    h.insert(CACHE_CONTROL, "no-store".parse().expect("static header"));
    // No scripts, no framing: the consent form can't be clickjacked.
    h.insert(
        CONTENT_SECURITY_POLICY,
        "default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; frame-ancestors 'none'"
            .parse()
            .expect("static header"),
    );
    r
}

/// A one-paragraph page.
pub(crate) fn message(
    status: StatusCode,
    look: impl Into<Look>,
    title: &str,
    text: &str,
) -> Response {
    page(status, look, title, &format!("<p>{}</p>", escape(text)))
}

pub(crate) fn expired(tenant_name: &str) -> Response {
    message(
        StatusCode::BAD_REQUEST,
        tenant_name,
        "This link doesn't work",
        "This sign-in link has expired or was already used. Start again from your app.",
    )
}

pub(crate) fn no_access(look: impl Into<Look>) -> Response {
    let look = look.into();
    let text = format!(
        "You signed in, but you don't have access to {}. Ask its administrator to add you.",
        look.name
    );
    message(StatusCode::FORBIDDEN, look, "No access", &text)
}

pub(crate) fn signed_in(look: impl Into<Look>) -> Response {
    let look = look.into();
    let text = format!("You're signed in to {}. You can close this tab.", look.name);
    message(StatusCode::OK, look, "You're signed in", &text)
}

pub(crate) fn internal(tenant_name: &str) -> Response {
    message(
        StatusCode::INTERNAL_SERVER_ERROR,
        tenant_name,
        "Something went wrong",
        "Something went wrong on our side. Try again in a moment.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_text_reads_on_any_brand_colour() {
        assert_eq!(text_on("#0a7c59"), "#fff");
        assert_eq!(text_on("#3b4cca"), "#fff");
        assert_eq!(text_on("#ffd166"), "#1b1500");
        assert_eq!(text_on("#ffffff"), "#1b1500");
    }

    #[tokio::test]
    async fn consent_button_uses_readable_text() {
        let look = Look {
            name: "Acme".into(),
            primary: Some("#ffd166".into()),
            logo: None,
            powered_by: true,
        };
        let res = page(
            StatusCode::OK,
            look,
            "Allow access?",
            "<button class=\"p\">Allow</button>",
        );
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("background:#ffd166;color:#1b1500"), "{html}");
    }
}
