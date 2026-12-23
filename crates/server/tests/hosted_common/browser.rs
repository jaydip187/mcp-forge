//! A browser for sign-in flows: follows redirects across the hosted
//! server's hosts (which it reaches over plain HTTP whatever the URL says),
//! the mock IdP and back, keeping cookies per host and path.

use std::sync::Mutex;

use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use reqwest::Method;

use super::{Hosted, BASE};

pub struct Page {
    pub status: u16,
    /// Where the page was served from (as the server named it).
    pub url: url::Url,
    pub body: String,
    pub location: Option<String>,
    pub headers: reqwest::header::HeaderMap,
}

struct Cookie {
    host: String,
    /// Set with `Domain=`: also sent to its subdomains.
    domain: bool,
    path: String,
    name: String,
    value: String,
}

pub struct Browser {
    client: reqwest::Client,
    port: u16,
    /// Other hosts (custom domains) that reach the server.
    extra: Vec<String>,
    jar: Mutex<Vec<Cookie>>,
    /// Every Set-Cookie header seen, in order.
    pub set_cookies: Mutex<Vec<String>>,
}

/// Whether a cookie for `path` goes with a request to `at` (RFC 6265 5.1.4):
/// `/t/acme` covers `/t/acme/x` but not `/t/acme-2`.
fn in_path(at: &str, path: &str) -> bool {
    at.strip_prefix(path)
        .is_some_and(|rest| rest.is_empty() || path.ends_with('/') || rest.starts_with('/'))
}

impl Browser {
    /// Reaches `BASE`, where every tenant has its `/t/{slug}`.
    pub fn new(h: &Hosted) -> Self {
        Self::with_hosts(h, &[])
    }

    /// Like [`new`](Self::new), also reaching `hosts` (custom domains).
    pub fn with_hosts(h: &Hosted, hosts: &[&str]) -> Self {
        let mut b = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .resolve(BASE, h.addr);
        for x in hosts {
            b = b.resolve(x, h.addr);
        }
        Self {
            client: b.build().unwrap(),
            port: h.addr.port(),
            extra: hosts.iter().map(|x| (*x).to_owned()).collect(),
            jar: Mutex::default(),
            set_cookies: Mutex::default(),
        }
    }

    fn ours(&self, host: &str) -> bool {
        host == BASE || self.extra.iter().any(|x| x == host)
    }

    /// The URL actually requested: ours over http on the test port.
    fn wire(&self, u: &url::Url) -> String {
        let mut w = u.clone();
        if w.host_str().is_some_and(|h| self.ours(h)) {
            w.set_scheme("http").unwrap();
            w.set_port(Some(self.port)).unwrap();
        }
        w.to_string()
    }

    fn cookie_header(&self, u: &url::Url) -> Option<String> {
        let host = u.host_str()?;
        let jar = self.jar.lock().unwrap();
        let v: Vec<String> = jar
            .iter()
            .filter(|c| {
                (c.host == host || (c.domain && host.ends_with(&format!(".{}", c.host))))
                    && in_path(u.path(), &c.path)
            })
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        (!v.is_empty()).then(|| v.join("; "))
    }

    fn keep(&self, u: &url::Url, header: &str) {
        self.set_cookies.lock().unwrap().push(header.to_owned());
        let mut parts = header.split(';').map(str::trim);
        let Some((name, value)) = parts.next().and_then(|nv| nv.split_once('=')) else {
            return;
        };
        let mut path = "/".to_owned();
        let mut gone = value.is_empty();
        let mut domain = None;
        for a in parts {
            let lower = a.to_ascii_lowercase();
            if let Some(d) = lower.strip_prefix("domain=") {
                domain = Some(d.trim_start_matches('.').to_owned());
            }
            if let Some(p) = lower.strip_prefix("path=") {
                path = a[5..5 + p.len()].to_owned();
            }
            if lower == "max-age=0" {
                gone = true;
            }
        }
        let here = u.host_str().unwrap_or_default().to_owned();
        if let Some(d) = &domain {
            // A host may only set cookies for itself or a parent domain.
            assert!(
                here == *d || here.ends_with(&format!(".{d}")),
                "{here} set a cookie for {d}"
            );
        }
        let is_domain = domain.is_some();
        let host = domain.unwrap_or(here);
        let mut jar = self.jar.lock().unwrap();
        jar.retain(|c| !(c.host == host && c.path == path && c.name == name));
        if !gone {
            jar.push(Cookie {
                domain: is_domain,
                host,
                path,
                name: name.to_owned(),
                value: value.to_owned(),
            });
        }
    }

    /// Sends a cookie as if this browser had received it (to try one
    /// somewhere it doesn't belong).
    pub fn plant(&self, host: &str, path: &str, name: &str, value: &str) {
        self.jar.lock().unwrap().push(Cookie {
            domain: false,
            host: host.into(),
            path: path.into(),
            name: name.into(),
            value: value.into(),
        });
    }

    /// Whether this browser would send the cookie `name` with a request to `url`.
    pub fn sends_cookie(&self, url: &str, name: &str) -> bool {
        self.cookie_header(&url.parse().unwrap())
            .is_some_and(|h| h.split("; ").any(|c| c.starts_with(&format!("{name}="))))
    }

    /// The value of the cookie `name` this browser holds for `site`: a host,
    /// or a host and the path the cookie is for (`mcp.test/t/acme`).
    pub fn cookie(&self, site: &str, name: &str) -> Option<String> {
        let (host, path) = match site.split_once('/') {
            Some((h, p)) => (h, Some(format!("/{p}"))),
            None => (site, None),
        };
        self.jar
            .lock()
            .unwrap()
            .iter()
            .find(|c| {
                c.host == host && c.name == name && path.as_ref().is_none_or(|p| *p == c.path)
            })
            .map(|c| c.value.clone())
    }

    /// One request, no redirects followed.
    pub async fn send(&self, method: Method, url: &str, form: Option<&[(&str, &str)]>) -> Page {
        self.send_with(method, url, form, &[]).await
    }

    /// [`send`](Self::send) with extra request headers.
    pub async fn send_with(
        &self,
        method: Method,
        url: &str,
        form: Option<&[(&str, &str)]>,
        headers: &[(&str, &str)],
    ) -> Page {
        let u = url::Url::parse(url).unwrap();
        let mut req = self.client.request(method, self.wire(&u));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some(c) = self.cookie_header(&u) {
            req = req.header(COOKIE, c);
        }
        if let Some(f) = form {
            let body = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(f.iter())
                .finish();
            req = req
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(body);
        }
        let r = req.send().await.unwrap();
        for h in r.headers().get_all(SET_COOKIE) {
            self.keep(&u, h.to_str().unwrap());
        }
        let location = r
            .headers()
            .get(LOCATION)
            .map(|l| u.join(l.to_str().unwrap()).unwrap().to_string());
        Page {
            status: r.status().as_u16(),
            headers: r.headers().clone(),
            url: u,
            location,
            body: r.text().await.unwrap_or_default(),
        }
    }

    /// A JSON request with this browser's cookies (and `X-CSRF-Token` when
    /// `csrf` is given): status and parsed body (`Null` if not JSON).
    pub async fn api(
        &self,
        method: Method,
        url: &str,
        body: Option<serde_json::Value>,
        csrf: Option<&str>,
    ) -> (u16, serde_json::Value) {
        let u = url::Url::parse(url).unwrap();
        let mut req = self.client.request(method, self.wire(&u));
        if let Some(c) = self.cookie_header(&u) {
            req = req.header(COOKIE, c);
        }
        if let Some(c) = csrf {
            req = req.header("x-csrf-token", c);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let r = req.send().await.unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap_or_default();
        (
            status,
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
        )
    }

    /// Sends raw bytes (an upload) with the session cookie and `csrf`.
    pub async fn upload(
        &self,
        method: Method,
        url: &str,
        bytes: Vec<u8>,
        content_type: &str,
        csrf: &str,
    ) -> u16 {
        let u = url::Url::parse(url).unwrap();
        let mut req = self
            .client
            .request(method, self.wire(&u))
            .header("content-type", content_type)
            .header("x-csrf-token", csrf)
            .body(bytes);
        if let Some(c) = self.cookie_header(&u) {
            req = req.header(COOKIE, c);
        }
        req.send().await.unwrap().status().as_u16()
    }

    pub async fn get(&self, url: &str) -> Page {
        self.send(Method::GET, url, None).await
    }

    /// GET `url` and follow redirects until a page that isn't one, or until
    /// `stop` says to stop before requesting a URL (returned as `location`).
    pub async fn follow_until(&self, url: &str, stop: impl Fn(&url::Url) -> bool) -> Page {
        let mut next = url.to_owned();
        for _ in 0..15 {
            let p = self.get(&next).await;
            match &p.location {
                Some(l) if (300..400).contains(&p.status) => {
                    if stop(&url::Url::parse(l).unwrap()) {
                        return p;
                    }
                    next = l.clone();
                }
                _ => return p,
            }
        }
        panic!("too many redirects from {url}");
    }

    pub async fn follow(&self, url: &str) -> Page {
        self.follow_until(url, |_| false).await
    }

    /// [`follow`](Self::follow), choosing the identity provider when it
    /// lands on a sign-in page that offers one.
    pub async fn follow_idp(&self, url: &str) -> Page {
        let page = self.follow(url).await;
        let pat = "class=\"oidc\" href=\"";
        match page.body.find(pat) {
            Some(i) if page.status == 200 && page.url.path().ends_with("/login") => {
                let rest = &page.body[i + pat.len()..];
                let href = rest[..rest.find('"').unwrap()].replace("&amp;", "&");
                let next = page.url.join(&href).unwrap();
                self.follow(next.as_str()).await
            }
            _ => page,
        }
    }
}
