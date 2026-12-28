//! The server-drawn pages for signing in, passwords and consent: one light
//! layout, with the form on the left and a tinted panel (picture and small
//! help text) on the right. Everything interpolated is escaped.

use std::sync::LazyLock;

use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use crate::oauth_core::escape;

/// How a site's pages look: whose name, colour and images they carry.
#[derive(Debug, Clone)]
pub(crate) struct Look {
    /// Empty when nobody's name may be shown.
    pub name: String,
    /// The tenant's name beside the operator's.
    pub tenant: Option<String>,
    pub color: Color,
    /// Same-origin address of the logo.
    pub logo: Option<String>,
    /// What stands in for a missing logo.
    pub mark: Mark,
    /// Same-origin address of the browser icon.
    pub icon: Option<String>,
    pub picture: Picture,
    /// Whose product the last line names.
    pub powered_by: Option<String>,
    /// The tenant's own look, not one it shares.
    pub own: bool,
}

/// The main colour, `#rrggbb` (validated when stored).
#[derive(Debug, Clone)]
pub(crate) enum Color {
    Standard,
    /// The operator's, with the shades worked out for the whole install.
    Operator(String),
    Tenant(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    Forge,
    /// The name's first letter.
    Letter,
    Nothing,
}

#[derive(Debug, Clone)]
pub(crate) enum Picture {
    BuiltIn,
    Own {
        url: String,
        width: u32,
        height: u32,
    },
    Nothing,
}

impl Look {
    /// The base address's pages when the operator has no brand.
    pub fn forge() -> Self {
        Self {
            name: super::brand::DEFAULT_NAME.into(),
            tenant: None,
            color: Color::Standard,
            logo: None,
            mark: Mark::Forge,
            icon: None,
            picture: Picture::BuiltIn,
            powered_by: None,
            own: false,
        }
    }

    /// Nothing but `name`: whose install this is can't be told right now.
    pub fn bare(name: &str) -> Self {
        Self {
            name: name.into(),
            mark: Mark::Nothing,
            picture: Picture::Nothing,
            ..Self::forge()
        }
    }
}

impl From<&Look> for Look {
    fn from(l: &Look) -> Self {
        l.clone()
    }
}

const PAPER: &str = "#fcfaf6";
const INK: &str = "#24241e";
const RUST: &str = "#994520";
const PANEL: &str = "#f6e7db";

/// The three channels of a `#rrggbb` colour.
fn rgb(hex: &str) -> [u8; 3] {
    [1, 3, 5].map(|i| {
        hex.get(i..i + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .unwrap_or(0)
    })
}

/// WCAG contrast between two `#rrggbb` colours.
fn contrast(a: &str, b: &str) -> f64 {
    let luminance = |hex: &str| {
        let [r, g, b] = rgb(hex).map(|c| {
            let c = f64::from(c) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Button text for a `#rrggbb` background: white or a dark ink, whichever
/// has the higher contrast (the portal makes the same choice).
fn text_on(bg: &str) -> &'static str {
    if contrast(bg, "#ffffff") >= contrast(bg, "#1b1500") {
        "#fff"
    } else {
        "#1b1500"
    }
}

/// 12% of a brand colour over white.
fn tint(hex: &str) -> String {
    let [r, g, b] = rgb(hex).map(|c| (255.0 - (255.0 - f64::from(c)) * 0.12).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// What goes on a page. Text marked HTML is trusted: escape what goes in.
pub(crate) struct Screen<'a> {
    pub title: &'a str,
    /// HTML under the title.
    pub intro: &'a str,
    /// A problem with the whole form, shown above it.
    pub alert: Option<&'a str>,
    /// HTML.
    pub body: &'a str,
    /// Small help text in the panel: heading, and HTML.
    pub help: &'a [(&'a str, String)],
    /// Whether the page has a password field (and so the "Show" script).
    pub script: bool,
}

/// Adds a "Show" button to each password field, and hides the password
/// again before the form is sent. Forms work without it.
const SHOW_JS: &str = "for(const i of document.querySelectorAll('input[type=password]')){const b=document.createElement('button'),n=i.labels[0].textContent.toLowerCase();const set=v=>{i.type=v?'text':'password';b.textContent=v?'Hide':'Show';b.setAttribute('aria-label',(v?'Hide ':'Show ')+n)};b.type='button';b.className='show';set(false);b.onclick=()=>{set(i.type==='password');i.focus()};i.form.addEventListener('submit',()=>set(false));i.after(b)}";

/// `script-src` for [`SHOW_JS`], by its hash.
static SHOW_CSP: LazyLock<String> = LazyLock::new(|| {
    let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(SHOW_JS));
    format!("; script-src 'sha256-{hash}'")
});

const CSS: &str = "@font-face{font-family:Inter;src:url(/auth/static/inter.woff2) format('woff2');font-weight:100 900;font-display:swap}
*{box-sizing:border-box}
body{margin:0;background:var(--paper);color:var(--ink);font:15px/1.5 Inter,ui-sans-serif,system-ui,sans-serif;-webkit-text-size-adjust:100%}
.w{min-height:100vh;min-height:100dvh;display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1fr)}
main{padding:32px clamp(20px,5vw,72px) 28px;display:flex;flex-direction:column;min-width:0}
.t{display:flex;align-items:center;gap:10px;margin:0;font-weight:650;letter-spacing:-.01em;overflow-wrap:anywhere}
.t img{height:30px;width:auto;max-width:160px;object-fit:contain}.t svg,.mark{width:30px;height:30px;flex:none}
.t i{font-style:normal;font-weight:450;color:var(--sub);border-left:1px solid var(--field);padding-left:10px}
.mark{border-radius:7px;display:grid;place-items:center;font-weight:700}
.f{margin:auto 0;padding:28px 0;width:100%;max-width:400px}
h1{margin:0;font-size:28px;line-height:1.15;letter-spacing:-.03em;font-weight:650;overflow-wrap:anywhere;text-wrap:balance}
.d{margin:8px 0 22px;color:var(--sub);overflow-wrap:anywhere}.d b{color:var(--ink);font-weight:600}
form{margin:0}.fd{margin:0 0 16px}label{display:block;font-weight:550;font-size:14px;margin:0 0 6px}
.in{position:relative}input:not([type=hidden]){display:block;width:100%;height:44px;padding:0 12px;font:inherit;font-size:16px;color:var(--ink);background:#fff;border:1px solid var(--field);border-radius:8px}
input[hidden]{display:none!important}.in:has(.show) input{padding-right:64px}
.show{position:absolute;right:4px;top:4px;height:36px;padding:0 10px;border:0;border-radius:6px;background:none;color:var(--sub);font:inherit;font-size:13px;cursor:pointer}
input[aria-invalid=true]{border-color:var(--bad)}.h{margin:6px 0 0;font-size:13px;color:var(--sub)}.e{margin:6px 0 0;font-size:13px;color:var(--bad)}
.go,.no{display:flex;align-items:center;justify-content:center;width:100%;min-height:44px;padding:8px 14px;border-radius:8px;font:inherit;font-weight:600;text-align:center;text-decoration:none;cursor:pointer}
.no{border:1px solid var(--field);background:#fff;color:var(--ink)}.two{display:grid;grid-template-columns:1fr 1fr;gap:10px}
a{color:var(--link);font-weight:550}.alt{margin:16px 0 0;font-size:14px}.alt a{text-decoration:none}.alt a:hover{text-decoration:underline}
:is(a,button,input):focus-visible{outline:2px solid var(--link);outline-offset:2px}
.note{margin:0 0 18px;padding:10px 12px;border:1px solid var(--line);border-radius:8px;background:#f4f0e8;color:var(--sub);font-size:14px}
.al{margin:0 0 18px;padding:10px 12px;border:1px solid #e3b6b1;border-radius:8px;background:#fbeceb;color:#7d1a14;font-size:14px}
.st{margin:0 0 22px;padding:0;list-style:none}.st li{padding:12px 0;border-top:1px solid var(--line);color:var(--sub)}.st b{display:block;color:var(--ink);font-weight:600}
code{font:13px ui-monospace,Menlo,Consolas,monospace;overflow-wrap:anywhere}
.facts{margin:0 0 20px;border:1px solid var(--line);border-radius:10px;background:#fff}.facts div{padding:10px 14px;border-top:1px solid var(--line)}.facts div:first-child{border-top:0}
.facts dt{font-size:12.5px;color:var(--sub)}.facts dd{margin:0;font-weight:550;overflow-wrap:anywhere}.facts dd a{float:right;margin-left:12px;font-size:13px}.facts small{font-size:13px;font-weight:400;color:var(--sub)}
.can{margin:0 0 20px;padding-left:18px;color:var(--sub);font-size:14px}.can li{margin:3px 0}
.pw{margin:0;font-size:12.5px;color:var(--sub)}
aside{--link:var(--panel-link);background:var(--panel);padding:28px clamp(20px,3vw,40px);display:flex;flex-direction:column;min-width:0}
.pic{flex:1;display:grid;place-items:center;min-height:0}.pic img{width:100%;max-width:310px;height:auto;max-height:60vh;object-fit:contain;display:block}
.help{margin:auto 0 0;display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:12px 22px;font-size:12.5px;line-height:1.45;color:var(--help)}
.help b{display:block;color:var(--ink);font-weight:600}.help p{margin:0;overflow-wrap:anywhere}.nw{white-space:nowrap}
@media(max-width:759px){.w{display:flex;flex-direction:column}main{flex:1;padding:26px 20px 22px}.f{margin:0;max-width:none;padding:30px 0 26px}h1{font-size:24px}.pw{margin-top:auto}.pic{display:none}aside{padding:18px 20px}.help{margin:0;grid-template-columns:1fr;gap:10px}}";

const FORGE_MARK: &str = "<svg viewBox=\"0 0 32 32\" aria-hidden=\"true\"><rect width=\"32\" height=\"32\" rx=\"7\" fill=\"#994520\"/><path d=\"M9 22V10l7 7 7-7v12\" fill=\"none\" stroke=\"#fffaf6\" stroke-width=\"3\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/></svg>";

/// The colours of one page.
struct Shades {
    primary: String,
    on: String,
    link: String,
    panel: String,
    panel_link: String,
    help_ink: &'static str,
}

impl Shades {
    fn of(color: &Color) -> Self {
        let ok = |c: &str| {
            c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit())
        };
        let (primary, on, panel, help_ink) = match color {
            Color::Operator(c) if ok(c) => {
                let p = forge_core::palette(c, false);
                return Self {
                    primary: p.primary,
                    on: p.on_primary,
                    panel_link: p.link.clone(),
                    link: p.link,
                    panel: p.tint,
                    help_ink: INK,
                };
            }
            Color::Tenant(c) if ok(c) => (&**c, text_on(c), tint(c), INK),
            _ => (RUST, "#fffaf6", PANEL.to_owned(), "#5b3421"),
        };
        // Links and focus rings in a pale brand colour couldn't be seen.
        let on_ground = |ground: &str| {
            let c = if contrast(primary, ground) >= 4.5 {
                primary
            } else {
                INK
            };
            c.to_owned()
        };
        Self {
            link: on_ground(PAPER),
            panel_link: on_ground(&panel),
            primary: primary.to_owned(),
            on: on.to_owned(),
            panel,
            help_ink,
        }
    }
}

/// Draws a page. Never framed, never cached, nothing from other sites, and
/// no script but [`SHOW_JS`] where the page asks for it.
pub(crate) fn screen(status: StatusCode, look: impl Into<Look>, p: Screen) -> Response {
    let look = look.into();
    let shades = Shades::of(&look.color);
    let Shades {
        primary,
        on,
        link,
        panel,
        panel_link,
        help_ink,
    } = &shades;
    let mark = match (&look.logo, look.mark) {
        (Some(src), _) => format!("<img src=\"{}\" alt=\"\">", escape(src)),
        (None, Mark::Forge) => FORGE_MARK.to_owned(),
        (None, Mark::Nothing) => String::new(),
        (None, Mark::Letter) => {
            let first = look.name.chars().find(|c| c.is_alphanumeric());
            first.map_or_else(String::new, |c| {
                let c = c.to_uppercase().to_string();
                format!(
                    "<span class=\"mark\" style=\"background:{primary};color:{on}\" aria-hidden=\"true\">{}</span>",
                    escape(&c)
                )
            })
        }
    };
    let mut names = String::new();
    if !look.name.is_empty() {
        names = format!("<span>{}</span>", escape(&look.name));
    }
    if let Some(t) = &look.tenant {
        names.push_str(&format!("<i>{}</i>", escape(t)));
    }
    let of = match &*look.name {
        "" => String::new(),
        n => format!(" · {}", escape(n)),
    };
    let icon = look.icon.as_ref().map_or_else(String::new, |i| {
        format!("<link rel=\"icon\" href=\"{}\">", escape(i))
    });
    let alert = p.alert.map_or_else(String::new, |a| {
        format!("<p class=\"al\" role=\"alert\">{}</p>", escape(a))
    });
    let intro = if p.intro.is_empty() {
        String::new()
    } else {
        format!("<p class=\"d\">{}</p>", p.intro)
    };
    let powered = look.powered_by.as_ref().map_or_else(String::new, |n| {
        format!("<p class=\"pw\">Powered by {}</p>", escape(n))
    });
    let (src, width, height) = match &look.picture {
        Picture::BuiltIn => ("/auth/static/stack.png", 858, 946),
        Picture::Own { url, width, height } => (&**url, *width, *height),
        Picture::Nothing => ("", 0, 0),
    };
    let picture = if src.is_empty() {
        String::new()
    } else {
        format!(
            "<div class=\"pic\"><img src=\"{}\" alt=\"\" width=\"{width}\" height=\"{height}\"></div>",
            escape(src)
        )
    };
    let help: String = p
        .help
        .iter()
        .map(|(h, t)| format!("<div><b>{}</b><p>{t}</p></div>", escape(h)))
        .collect();
    let help = if help.is_empty() {
        help
    } else {
        format!("<div class=\"help\">{help}</div>")
    };
    let script = if p.script {
        format!("<script>{SHOW_JS}</script>")
    } else {
        String::new()
    };
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{title}{of}</title>{icon}\
         <style>:root{{color-scheme:light;--paper:{PAPER};--ink:{INK};--sub:#595a51;--line:#ddd9d1;--field:#c9c4b9;--bad:#b3261e;\
         --panel:{panel};--help:{help_ink};--link:{link};--panel-link:{panel_link}}}\n{CSS}\n\
         .go{{background:{primary};color:{on};border:1px solid {link}}}</style></head>\
         <body><div class=\"w\"><main><p class=\"t\">{mark}{names}</p>\
         <div class=\"f\"><h1>{title}</h1>{intro}{alert}{body}</div>{powered}</main>\
         <aside>{picture}{help}</aside></div>{script}</body></html>",
        title = escape(p.title),
        body = p.body,
    );
    let mut r = (status, Html(html)).into_response();
    let h = r.headers_mut();
    h.insert(CACHE_CONTROL, "no-store".parse().expect("static header"));
    // No framing: the consent form can't be clickjacked. (No `form-action`:
    // browsers apply it to the redirect after a form too, and these forms
    // lead to other sites.)
    let csp = format!(
        "default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; font-src 'self'; base-uri 'none'; frame-ancestors 'none'{}",
        if p.script { SHOW_CSP.as_str() } else { "" }
    );
    h.insert(CONTENT_SECURITY_POLICY, csp.parse().expect("ASCII header"));
    r
}

/// What a form field holds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Username,
    Text,
    Password { new: bool },
}

/// One labelled field. `hint` is HTML; an error replaces it.
pub(crate) fn field(
    label: &str,
    name: &str,
    kind: Field,
    value: &str,
    hint: &str,
    error: Option<&str>,
    focus: bool,
) -> String {
    let attrs = match kind {
        Field::Username => {
            "type=\"text\" autocomplete=\"username\" autocapitalize=\"none\" autocorrect=\"off\" spellcheck=\"false\" maxlength=\"254\""
        }
        Field::Text => {
            "type=\"text\" autocapitalize=\"none\" autocorrect=\"off\" spellcheck=\"false\" maxlength=\"254\""
        }
        Field::Password { new: true } => {
            "type=\"password\" autocomplete=\"new-password\""
        }
        Field::Password { new: false } => "type=\"password\" autocomplete=\"current-password\"",
    };
    let value = if value.is_empty() {
        String::new()
    } else {
        format!(" value=\"{}\"", escape(value))
    };
    let (note, tied) = match (error, hint) {
        (Some(e), _) => (
            format!("<p class=\"e\" id=\"{name}-error\">{}</p>", escape(e)),
            format!(" aria-invalid=\"true\" aria-describedby=\"{name}-error\""),
        ),
        (None, "") => Default::default(),
        (None, h) => (
            format!("<p class=\"h\" id=\"{name}-hint\">{h}</p>"),
            format!(" aria-describedby=\"{name}-hint\""),
        ),
    };
    format!(
        "<div class=\"fd\"><label for=\"{name}\">{label}</label><div class=\"in\">\
         <input id=\"{name}\" name=\"{name}\" {attrs}{value}{tied} required{}></div>{note}</div>",
        if focus { " autofocus" } else { "" },
        label = escape(label),
    )
}

/// A hidden form value.
pub(crate) fn hidden(name: &str, value: &str) -> String {
    format!(
        "<input type=\"hidden\" name=\"{name}\" value=\"{}\">",
        escape(value)
    )
}

/// The main button of a page without a form.
pub(crate) fn go(label: &str, href: &str) -> String {
    format!(
        "<a class=\"go\" href=\"{}\">{}</a>",
        escape(href),
        escape(label)
    )
}

/// A page with only words, and perhaps one thing to do next.
pub(crate) fn message(
    status: StatusCode,
    look: impl Into<Look>,
    title: &str,
    text: &str,
    next: Option<(&str, &str)>,
) -> Response {
    let body = next.map_or_else(String::new, |(label, href)| go(label, href));
    screen(
        status,
        look,
        Screen {
            title,
            intro: &escape(text),
            alert: None,
            body: &body,
            help: &[],
            script: false,
        },
    )
}

/// A one-time value that is unknown, used or too old. `sign_in` is where
/// to start again.
pub(crate) fn expired(look: impl Into<Look>, sign_in: &str) -> Response {
    message(
        StatusCode::BAD_REQUEST,
        look,
        "This sign-in took too long",
        "This sign-in link has expired or was already used. Start again.",
        Some(("Go to sign in", sign_in)),
    )
}

pub(crate) fn no_access(look: impl Into<Look>) -> Response {
    let look = look.into();
    let text = format!(
        "You signed in, but you don't have access to {}. Ask its administrator to add you.",
        look.name
    );
    message(StatusCode::FORBIDDEN, look, "No access", &text, None)
}

pub(crate) fn signed_out(look: impl Into<Look>, sign_in: &str) -> Response {
    screen(
        StatusCode::OK,
        look,
        Screen {
            title: "You're signed out",
            intro: "You can close this tab.",
            alert: None,
            body: &go("Sign in again", sign_in),
            help: &[("On a shared computer?", "Close the browser too.".into())],
            script: false,
        },
    )
}

pub(crate) fn signed_in(look: impl Into<Look>) -> Response {
    let look = look.into();
    let text = format!("You're signed in to {}. You can close this tab.", look.name);
    message(StatusCode::OK, look, "You're signed in", &text, None)
}

/// What a sign-in form shows.
pub(crate) struct SignInPage<'a> {
    pub action: &'a str,
    /// Hidden values to send back.
    pub keep: &'a [(&'a str, &'a str)],
    /// What was typed before.
    pub login: &'a str,
    pub alert: Option<&'a str>,
    pub forgot: &'a str,
    /// Another way in: question, link text, link.
    pub other: Option<(&'a str, &'a str, &'a str)>,
    /// The app being connected: its name and where it is.
    pub app: Option<(&'a str, &'a str)>,
}

/// The one answer to a failed password sign-in.
pub(crate) const WRONG: &str = "That username and password don't match. Check both and try again.";

/// The password sign-in form.
pub(crate) fn sign_in(status: StatusCode, look: impl Into<Look>, p: &SignInPage) -> Response {
    let look = look.into();
    let (title, intro) = match p.app {
        Some((app, host)) => (
            format!("Sign in to connect {app}"),
            format!(
                "You'll go back to <b>{}</b> when you're done.",
                escape(host)
            ),
        ),
        None => (
            "Sign in".into(),
            "Use the username your administrator gave you.".into(),
        ),
    };
    let keep: String = p.keep.iter().map(|(k, v)| hidden(k, v)).collect();
    let typed = !p.login.is_empty();
    let body = format!(
        "<form method=\"post\" action=\"{}\">{keep}{}{}<button class=\"go\">Sign in</button></form>\
         <p class=\"alt\"><a href=\"{}\">Forgot your password?</a></p>",
        escape(p.action),
        field("Username", "login", Field::Username, p.login, "", None, !typed),
        field(
            "Password",
            "password",
            Field::Password { new: false },
            "",
            "",
            None,
            typed
        ),
        escape(p.forgot),
    );
    let mut help = vec![(
        "Your username",
        if look.own {
            "Your administrator gave it to you.".to_owned()
        } else {
            "It ends with your organization, like <span class=\"nw\">ravi-acme</span>.".into()
        },
    )];
    help.push(match p.other {
        Some((question, text, href)) => (
            question,
            format!(
                "<a class=\"oidc\" href=\"{}\">{}</a>",
                escape(href),
                escape(text)
            ),
        ),
        None => (
            "Forgot your password?",
            "Ask your administrator for a reset link.".into(),
        ),
    });
    screen(
        status,
        look,
        Screen {
            title: &title,
            intro: &intro,
            alert: p.alert,
            body: &body,
            help: &help,
            script: true,
        },
    )
}

/// Problems with a new password, by field.
#[derive(Default)]
pub(crate) struct PasswordErrors {
    /// Only when changing a password.
    pub current: Option<String>,
    pub password: Option<String>,
    pub again: Option<String>,
}

impl PasswordErrors {
    pub fn any(&self) -> bool {
        self.current.is_some() || self.password.is_some() || self.again.is_some()
    }
}

pub(crate) const MISMATCH: &str = "The two passwords don't match.";
/// A `check_password` message as a sentence under the field.
pub(crate) fn password_problem(message: &str) -> String {
    match message {
        m if m.contains("at least") => "Use at least 12 characters.".into(),
        m if m.contains("the login") => "Your password can't be your username.".into(),
        m if m.contains("too common") => "That password is too common. Choose another.".into(),
        m => format!("Your password {m}."),
    }
}

pub(crate) const PASSWORD_RULE: &str =
    "At least 12 characters. Not your username or a common password.";

/// The two fields for choosing a new password.
pub(crate) fn new_password_fields(errors: &PasswordErrors, focus: bool) -> String {
    let new = Field::Password { new: true };
    field(
        "New password",
        "password",
        new,
        "",
        PASSWORD_RULE,
        errors.password.as_deref(),
        focus,
    ) + &field(
        "Type it again",
        "password2",
        new,
        "",
        "",
        errors.again.as_deref(),
        false,
    )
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
    reset: bool,
    errors: &PasswordErrors,
) -> Response {
    let login = escape(login);
    let (title, button, once) = if reset {
        (
            "Reset your password",
            "Reset password and sign in",
            "After you reset your password, it stops working.",
        )
    } else {
        (
            "Set your password",
            "Set password and sign in",
            "After you set a password, it stops working.",
        )
    };
    let intro = if reset {
        format!("For <b>{login}</b>. This signs you out everywhere else.")
    } else {
        format!("For <b>{login}</b>. You'll use it to sign in.")
    };
    let body = format!(
        "<form method=\"post\" action=\"{}\">{}\
         <input type=\"text\" name=\"login\" value=\"{login}\" autocomplete=\"username\" hidden readonly>\
         {}<button class=\"go\">{button}</button></form>",
        escape(&format!("{prefix}/auth/link")),
        hidden("token", token),
        new_password_fields(errors, true),
    );
    let not_you = format!("Not {login}?");
    let help = [
        ("This link works once", once.to_owned()),
        (
            "Someone else's link?",
            format!("{not_you} Close this page and tell your administrator."),
        ),
    ];
    no_referrer(screen(
        status,
        look,
        Screen {
            title,
            intro: &intro,
            alert: None,
            body: &body,
            help: &help,
            script: true,
        },
    ))
}

/// The form for changing one's own password.
pub(crate) fn change_password(
    status: StatusCode,
    look: impl Into<Look>,
    prefix: &str,
    csrf: &str,
    login: &str,
    alert: Option<&str>,
    errors: &PasswordErrors,
) -> Response {
    let login = escape(login);
    let new_is_wrong = errors.current.is_none() && errors.any();
    let body = format!(
        "<form method=\"post\" action=\"{}\">{}\
         <input type=\"text\" name=\"login\" value=\"{login}\" autocomplete=\"username\" hidden readonly>\
         {}{}<button class=\"go\">Change password</button></form>\
         <p class=\"alt\"><a href=\"{}\">Cancel</a></p>",
        escape(&format!("{prefix}/auth/change-password")),
        hidden("csrf", csrf),
        field(
            "Current password",
            "current",
            Field::Password { new: false },
            "",
            "",
            errors.current.as_deref(),
            !new_is_wrong,
        ),
        new_password_fields(errors, new_is_wrong),
        escape(&format!("{prefix}/")),
    );
    screen(
        status,
        look,
        Screen {
            title: "Change your password",
            intro: &format!("Signed in as <b>{login}</b>."),
            alert,
            body: &body,
            help: &[(
                "What happens next",
                "You stay signed in here and are signed out everywhere else.".into(),
            )],
            script: true,
        },
    )
}

/// A password link that is unknown, used, cancelled or expired (410).
pub(crate) fn link_gone(look: impl Into<Look>, sign_in: &str) -> Response {
    let body = format!(
        "<ul class=\"st\"><li><b>Ask your administrator for a new link</b>\
         Set-password links last 24 hours. Reset links last 1 hour.</li></ul>{}",
        go("Go to sign in", sign_in)
    );
    let help = [(
        "Already set your password?",
        "Sign in with it. You don't need the link again.".to_owned(),
    )];
    no_referrer(screen(
        StatusCode::GONE,
        look,
        Screen {
            title: "This link no longer works",
            intro: "It was already used, replaced by a newer one, or it expired.",
            alert: None,
            body: &body,
            help: &help,
            script: false,
        },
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

pub(crate) fn internal(look: impl Into<Look>) -> Response {
    message(
        StatusCode::INTERNAL_SERVER_ERROR,
        look,
        "Something went wrong",
        &match forge_mcp::fault::current_ref() {
            Some(r) => format!("Reference {r}. The problem is on our side. Try again in a moment."),
            None => "The problem is on our side. Try again in a moment.".to_owned(),
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branded(primary: &str) -> Look {
        Look {
            name: "Acme".into(),
            color: Color::Tenant(primary.into()),
            mark: Mark::Letter,
            picture: Picture::Nothing,
            powered_by: Some("mcp-forge".into()),
            ..Look::forge()
        }
    }

    async fn html(look: Look) -> String {
        let res = message(StatusCode::OK, look, "Hi", "There", Some(("Go", "/x")));
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }

    #[test]
    fn button_text_reads_on_any_brand_colour() {
        assert_eq!(text_on("#0a7c59"), "#fff");
        assert_eq!(text_on("#3b4cca"), "#fff");
        assert_eq!(text_on("#ffd166"), "#1b1500");
        assert_eq!(text_on("#ffffff"), "#1b1500");
    }

    #[test]
    fn standard_colours_are_readable() {
        for (fg, bg) in [
            (INK, PAPER),
            ("#595a51", PAPER),
            (RUST, PAPER),
            (RUST, PANEL),
            ("#5b3421", PANEL),
            ("#fffaf6", RUST),
            ("#b3261e", PAPER),
            ("#7d1a14", "#fbeceb"),
        ] {
            assert!(contrast(fg, bg) >= 4.5, "{fg} on {bg}");
        }
    }

    #[tokio::test]
    async fn brand_button_uses_readable_text() {
        let html = html(branded("#ffd166")).await;
        assert!(html.contains("background:#ffd166;color:#1b1500"), "{html}");
    }

    #[tokio::test]
    async fn unbranded_page_is_light_without_gradients() {
        let html = html(Look::forge()).await;
        assert!(html.contains("background:#994520;color:#fffaf6"), "{html}");
        assert!(html.contains("color-scheme:light;"), "{html}");
        assert!(!html.contains("prefers-color-scheme"), "{html}");
        assert!(!html.contains("gradient("), "{html}");
    }

    /// A pale brand can't be the focus ring or a link (invisible on paper).
    #[tokio::test]
    async fn pale_brand_keeps_focus_and_links_visible() {
        let pale = html(branded("#fffbe6")).await;
        assert!(pale.contains("--link:#24241e"), "{pale}");
        assert!(pale.contains("outline:2px solid var(--link)"), "{pale}");
        let dark = html(branded("#0a7c59")).await;
        assert!(dark.contains("--link:#0a7c59"), "{dark}");
        assert!(dark.contains("--panel:#e2efeb"), "{dark}");
    }
}
