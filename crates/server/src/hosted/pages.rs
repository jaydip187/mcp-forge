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
        .map(|c| (escape(c), text_on(c).to_string()))
        // No brand colour: the app's primary, ink on paper in either theme.
        .unwrap_or_else(|| ("var(--ink)".to_string(), "var(--bg)".to_string()));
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
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">         <title>{title} · {tenant}</title>         <style>:root{{color-scheme:light dark;--bg:#fff;--ink:#0a0b0f;--sub:#5f5f66;--faint:#8b8b92;--line:rgba(0,0,0,.1)}}         @media (prefers-color-scheme:dark){{:root{{--bg:#08090a;--ink:#f5f5f4;--sub:#a1a1aa;--faint:#71717a;--line:rgba(255,255,255,.1)}}}}         body{{font:14px/1.55 Inter,ui-sans-serif,system-ui,sans-serif;max-width:24rem;margin:14vh auto;padding:0 1.5rem;color:var(--ink);background:var(--bg)}}         .t{{color:var(--sub);font-size:.85rem;font-weight:600;display:flex;align-items:center;gap:.6rem}}         h1{{font-size:1.6rem;font-weight:600;letter-spacing:-.015em;margin:1.4rem 0 1rem}}p{{color:var(--sub)}}dl{{display:grid;grid-template-columns:auto 1fr;gap:.3rem 1rem}}         dt{{color:var(--sub)}}button{{font:inherit;font-weight:500;height:34px;padding:0 .9rem;border-radius:6px;border:1px solid var(--line);         background:var(--bg);color:var(--ink);cursor:pointer;margin-right:.5rem}}button.p{{background:{primary};color:{on_primary};border-color:{primary}}}         button:focus-visible,input:focus-visible,a:focus-visible{{outline:2px solid var(--ink);outline-offset:2px}}a{{color:var(--ink);font-weight:500}}         .f{{margin-top:3rem;color:var(--faint);font-size:.8rem}}label{{display:block;margin:.9rem 0;font-weight:500;font-size:13px}}         input{{font:inherit;font-weight:400;display:block;width:100%;box-sizing:border-box;margin-top:.35rem;height:34px;padding:0 .7rem;         border:1px solid var(--line);border-radius:6px;background:var(--bg);color:var(--ink)}}input[hidden]{{display:none}}.e{{color:#dc2626}}</style>         <p class=\"t\">{logo}{tenant}</p><h1>{title}</h1>{body}{footer}</html>",
        title = escape(title),
        tenant = escape(&look.name),
        primary = primary.0,
        on_primary = primary.1,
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

/// The password sign-in page, posting to `{prefix}/auth/password`, with a
/// link to the identity provider when there is one (`oidc_href`). `next`
/// is a checked site path; `failed` shows the one sign-in error there is.
pub(crate) fn sign_in(
    status: StatusCode,
    look: impl Into<Look>,
    prefix: &str,
    next: Option<&str>,
    oidc_href: Option<&str>,
    failed: bool,
) -> Response {
    let error = if failed {
        "<p class=\"e\" role=\"alert\">That login and password didn't work.</p>"
    } else {
        ""
    };
    let next = next
        .map(|n| {
            format!(
                "<input type=\"hidden\" name=\"next\" value=\"{}\">",
                escape(n)
            )
        })
        .unwrap_or_default();
    let oidc = oidc_href
        .map(|h| {
            format!(
                "<p>Or <a class=\"oidc\" href=\"{}\">sign in with your organization's account</a>.</p>",
                escape(h)
            )
        })
        .unwrap_or_default();
    let body = format!(
        "{error}<form method=\"post\" action=\"{action}\">{next}         <label>Login<input name=\"login\" autocomplete=\"username\" maxlength=\"254\" required autofocus></label>         <label>Password<input type=\"password\" name=\"password\" autocomplete=\"current-password\" required></label>         <button class=\"p\">Sign in</button></form>{oidc}",
        action = escape(&format!("{prefix}/auth/password")),
    );
    page(status, look, "Sign in", &body)
}

/// The page a password link opens: a form posting the link's `token` and
/// the new password back to `{prefix}/auth/link`. The token is the
/// credential, so the page is never cached and sends no referrer.
pub(crate) fn set_password(
    status: StatusCode,
    look: impl Into<Look>,
    prefix: &str,
    token: &str,
    login: &str,
    errors: &[String],
) -> Response {
    let errors: String = errors
        .iter()
        .map(|e| format!("<p class=\"e\" role=\"alert\">Password {}.</p>", escape(e)))
        .collect();
    let body = format!(
        "<p>Choose a password for <strong>{login}</strong>: at least 12 characters,          not a common password and not your login.</p>{errors}         <form method=\"post\" action=\"{action}\">         <input type=\"hidden\" name=\"token\" value=\"{token}\">         <input type=\"text\" name=\"login\" value=\"{login}\" autocomplete=\"username\" hidden readonly>         <label>New password<input type=\"password\" name=\"password\" autocomplete=\"new-password\" minlength=\"12\" required autofocus></label>         <button class=\"p\">Set password</button></form>",
        login = escape(login),
        token = escape(token),
        action = escape(&format!("{prefix}/auth/link")),
    );
    no_referrer(page(status, look, "Set your password", &body))
}

/// A password link that is unknown, used, cancelled or expired (410).
pub(crate) fn link_gone(look: impl Into<Look>) -> Response {
    no_referrer(message(
        StatusCode::GONE,
        look,
        "This link no longer works",
        "This link is no longer valid: it was already used, replaced by a newer one, or it expired. Ask an administrator for a new link.",
    ))
}

/// Sends no `Referer` from the page (its URL holds a secret).
pub(crate) fn no_referrer(mut r: Response) -> Response {
    r.headers_mut().insert(
        axum::http::header::REFERRER_POLICY,
        "no-referrer".parse().expect("static header"),
    );
    r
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

    #[tokio::test]
    async fn unbranded_page_follows_the_theme_without_gradients() {
        let look = Look {
            name: "Acme".into(),
            primary: None,
            logo: None,
            powered_by: true,
        };
        let res = page(
            StatusCode::OK,
            look,
            "Sign in",
            "<button class=\"p\">Go</button>",
        );
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            html.contains("background:var(--ink);color:var(--bg)"),
            "{html}"
        );
        assert!(html.contains("prefers-color-scheme:dark"), "{html}");
        assert!(!html.contains("gradient("), "{html}");
    }

    /// A pale brand can't be the focus ring (invisible on white), and links
    /// follow the theme instead of the browser's light-mode blue.
    #[tokio::test]
    async fn pale_brand_keeps_focus_and_links_visible_in_both_themes() {
        let look = Look {
            name: "Acme".into(),
            primary: Some("#fffbe6".into()),
            logo: None,
            powered_by: true,
        };
        let res = page(StatusCode::OK, look, "Sign in", "<a href=\"/x\">SSO</a>");
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("outline:2px solid var(--ink)"), "{html}");
        assert!(!html.contains("outline:2px solid #fffbe6"), "{html}");
        assert!(html.contains("color-scheme:light dark"), "{html}");
        assert!(html.contains("a{color:var(--ink)"), "{html}");
    }
}
