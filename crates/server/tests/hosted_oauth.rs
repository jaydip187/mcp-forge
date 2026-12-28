//! The per-tenant OAuth server: discovery, registration, authorize →
//! sign-in → consent → code, tokens, and OAuth tokens on hosted `/mcp`.

mod hosted_common;

use hosted_common::accounts::{post, PW};
use hosted_common::browser::{Browser, Page};
use hosted_common::mock_idp::MockIdp;
use hosted_common::{Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

async fn setup() -> Option<(Hosted, MockIdp)> {
    let idp = MockIdp::start().await;
    let h = Hosted::start_oidc(env!("CARGO_CRATE_NAME"), &idp).await?;
    Some((h, idp))
}

/// A tenant with projects `crm` and `billing`.
async fn tenant(h: &Hosted) -> String {
    let slug = uniq("t");
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": slug, "name": format!("Acme {slug}") }),
    )
    .await;
    for p in ["crm", "billing"] {
        h.ok(
            Method::POST,
            &format!("/tenants/{slug}/projects?dry_run=false"),
            json!({ "slug": p, "name": p, "bundle": json!({ "version": 1 }).to_string() }),
        )
        .await;
    }
    slug
}

fn origin(t: &str) -> String {
    format!("https://{BASE}/t/{t}")
}

/// A reqwest call to one of the server's hosts (the URL as the server names it).
async fn call(
    h: &Hosted,
    method: Method,
    url: &str,
    json_body: Option<Value>,
    form: Option<&[(&str, &str)]>,
) -> (u16, reqwest::header::HeaderMap, String) {
    let u = url::Url::parse(url).unwrap();
    let host = u.host_str().unwrap().to_owned();
    let mut req = h
        .http(&host)
        .request(method, h.url(&host, &u[url::Position::BeforePath..]));
    if let Some(b) = json_body {
        req = req.json(&b);
    }
    if let Some(f) = form {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(f.iter())
            .finish();
        req = req
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body);
    }
    let r = req.send().await.unwrap();
    let (s, hd) = (r.status().as_u16(), r.headers().clone());
    (s, hd, r.text().await.unwrap())
}

async fn register(h: &Hosted, origin: &str) -> String {
    let (s, _, body) = call(
        h,
        Method::POST,
        &format!("{origin}/oauth/register"),
        Some(json!({ "client_name": "Claude", "redirect_uris": [REDIRECT], "token_endpoint_auth_method": "none" })),
        None,
    )
    .await;
    assert_eq!(s, 201, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["client_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

struct Pkce {
    verifier: String,
    challenge: String,
}

fn pkce() -> Pkce {
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    Pkce {
        challenge: forge_exec_http::oauth::pkce_challenge(&verifier),
        verifier,
    }
}

fn authorize_url(origin: &str, client: &str, project: &str, p: &Pkce) -> String {
    let mut u = url::Url::parse(&format!("{origin}/oauth/authorize")).unwrap();
    u.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client)
        .append_pair("redirect_uri", REDIRECT)
        .append_pair("state", "st-1")
        .append_pair("code_challenge", &p.challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &format!("{origin}/mcp/{project}"));
    u.into()
}

fn csrf(page: &Page) -> String {
    let i = page
        .body
        .find("name=\"csrf\" value=\"")
        .expect("a consent form")
        + 19;
    page.body[i..i + page.body[i..].find('"').unwrap()].to_owned()
}

fn query(url: &str) -> std::collections::HashMap<String, String> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

/// Browses from authorize to the consent page (signing in at the IdP).
async fn to_consent(b: &Browser, origin: &str, client: &str, project: &str, p: &Pkce) -> Page {
    b.follow_idp(&authorize_url(origin, client, project, p))
        .await
}

async fn decide(b: &Browser, consent: &Page, decision: &str) -> Page {
    let c = csrf(consent);
    b.send(
        Method::POST,
        consent.url.as_str(),
        Some(&[("csrf", &c), ("decision", decision)]),
    )
    .await
}

async fn exchange(h: &Hosted, origin: &str, client: &str, code: &str, p: &Pkce) -> (u16, Value) {
    let (s, _, body) = call(
        h,
        Method::POST,
        &format!("{origin}/oauth/token"),
        None,
        Some(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT),
            ("client_id", client),
            ("code_verifier", &p.verifier),
        ]),
    )
    .await;
    (s, serde_json::from_str(&body).unwrap_or(Value::Null))
}

async fn mcp_status(h: &Hosted, t: &str, project: &str, bearer: &str) -> u16 {
    let host = format!("{BASE}/t/{t}");
    h.http(&host)
        .post(h.url(&host, &format!("/mcp/{project}")))
        .bearer_auth(bearer)
        .header("accept", "application/json, text/event-stream")
        .json(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": { "name": "t", "version": "1" } } }),
        )
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// Signs `email` up as a member and returns an approved access token.
async fn connect(
    h: &Hosted,
    idp: &MockIdp,
    t: &str,
    email: &str,
    project: &str,
) -> (Browser, String) {
    let o = origin(t);
    idp.sign_in_as(&uniq("sub"), Some(email), true);
    let client = register(h, &o).await;
    let p = pkce();
    let b = Browser::new(h);
    let consent = to_consent(&b, &o, &client, project, &p).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    let done = decide(&b, &consent, "approve").await;
    assert_eq!(done.status, 303, "{}", done.body);
    let code = query(done.location.as_ref().unwrap())["code"].clone();
    let (s, tok) = exchange(h, &o, &client, &code, &p).await;
    assert_eq!(s, 200, "{tok}");
    (b, tok["access_token"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn discovery_is_per_tenant() {
    let Some((h, _)) = setup().await else {
        return;
    };
    let (a, b) = (tenant(&h).await, tenant(&h).await);
    for (t, o) in [
        (&a, origin(&a)),
        (&b, origin(&b)),
        (&a, format!("https://{BASE}/t/{a}")),
    ] {
        let (s, _, body) = call(
            &h,
            Method::GET,
            &format!("{o}/.well-known/oauth-authorization-server"),
            None,
            None,
        )
        .await;
        assert_eq!(s, 200, "{body}");
        let m: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(m["issuer"], json!(o), "{t}");
        assert_eq!(
            m["authorization_endpoint"],
            json!(format!("{o}/oauth/authorize"))
        );
        assert_eq!(m["code_challenge_methods_supported"], json!(["S256"]));
        let (s, _, body) = call(
            &h,
            Method::GET,
            &format!("{o}/.well-known/oauth-protected-resource/mcp/crm"),
            None,
            None,
        )
        .await;
        assert_eq!(s, 200, "{body}");
        let r: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(r["resource"], json!(format!("{o}/mcp/crm")));
        assert_eq!(r["authorization_servers"], json!([o]));
    }
    // RFC 8414 / 9728 path-insertion forms for path routing.
    let (s, _, body) = call(
        &h,
        Method::GET,
        &format!("https://{BASE}/.well-known/oauth-authorization-server/t/{a}"),
        None,
        None,
    )
    .await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["issuer"],
        json!(format!("https://{BASE}/t/{a}"))
    );
    let (s, _, _) = call(
        &h,
        Method::GET,
        &format!("https://{BASE}/.well-known/oauth-protected-resource/t/{a}/mcp/crm"),
        None,
        None,
    )
    .await;
    assert_eq!(s, 200);
    let (s, _, _) = call(
        &h,
        Method::GET,
        &format!(
            "{}/.well-known/oauth-protected-resource/mcp/nope",
            origin(&a)
        ),
        None,
        None,
    )
    .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn unauthenticated_mcp_points_at_metadata() {
    let Some((h, _)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let host = format!("{BASE}/t/{t}");
    let r = h
        .http(&host)
        .post(h.url(&host, "/mcp/crm"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let www = r.headers()["www-authenticate"].to_str().unwrap().to_owned();
    assert_eq!(
        www,
        format!(
            "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp/crm\"",
            origin(&t)
        )
    );
    let r = h
        .http(BASE)
        .post(h.url(BASE, &format!("/t/{t}/mcp/crm")))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    let www = r.headers()["www-authenticate"].to_str().unwrap().to_owned();
    assert!(
        www.contains(&format!(
            "https://{BASE}/t/{t}/.well-known/oauth-protected-resource/mcp/crm"
        )),
        "{www}"
    );
}

#[tokio::test]
async fn full_flow_with_consent() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("alice"));
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": email, "role": "member" }),
    )
    .await;
    let o = origin(&t);
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let client = register(&h, &o).await;
    let p = pkce();
    let b = Browser::new(&h);
    let consent = to_consent(&b, &o, &client, "crm", &p).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    assert!(consent.url.as_str().starts_with(&format!("{o}/")));
    for shown in ["Claude", "claude.ai", "crm", &format!("Acme {t}")] {
        assert!(
            consent.body.contains(shown),
            "consent page lacks {shown}: {}",
            consent.body
        );
    }
    // A wrong CSRF token is refused.
    let bad = b
        .send(
            Method::POST,
            consent.url.as_str(),
            Some(&[("csrf", "nope"), ("decision", "approve")]),
        )
        .await;
    assert_eq!(bad.status, 403, "{}", bad.body);

    let done = decide(&b, &consent, "approve").await;
    assert_eq!(done.status, 303, "{}", done.body);
    let back = done.location.unwrap();
    assert!(back.starts_with(REDIRECT), "{back}");
    let q = query(&back);
    assert_eq!(q["state"], "st-1");
    assert_eq!(q["iss"], o);
    let (s, tok) = exchange(&h, &o, &client, &q["code"], &p).await;
    assert_eq!(s, 200, "{tok}");
    let access = tok["access_token"].as_str().unwrap();
    assert!(access.starts_with("mcpo_"));
    let c = h.connect(&t, "crm", access).await;
    c.list_all_tools().await.unwrap();
    // The token is for crm only.
    assert_eq!(mcp_status(&h, &t, "billing", access).await, 401);

    // The grant shows who approved it.
    let grants = h
        .ok(Method::GET, &format!("/tenants/{t}/grants"), Value::Null)
        .await;
    assert_eq!(grants[0]["subject_email"], json!(email));
    // Consent is in the audit log.
    let log = h
        .ok(Method::GET, &format!("/audit?tenant={t}"), Value::Null)
        .await;
    assert!(
        log.as_array()
            .unwrap()
            .iter()
            .any(|r| r["action"] == "oauth.approve"),
        "{log}"
    );

    // Refresh rotates.
    let (s, _, body) = call(
        &h,
        Method::POST,
        &format!("{o}/oauth/token"),
        None,
        Some(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", tok["refresh_token"].as_str().unwrap()),
            ("client_id", &client),
        ]),
    )
    .await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(mcp_status(&h, &t, "crm", access).await, 401);
}

#[tokio::test]
async fn deny_sends_access_denied() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("a"));
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": email, "role": "admin" }),
    )
    .await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let o = origin(&t);
    let client = register(&h, &o).await;
    let b = Browser::new(&h);
    let consent = to_consent(&b, &o, &client, "crm", &pkce()).await;
    let done = decide(&b, &consent, "deny").await;
    assert_eq!(done.status, 303);
    assert_eq!(
        query(done.location.as_ref().unwrap())["error"],
        "access_denied"
    );
}

#[tokio::test]
async fn authorization_code_works_once() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("a"));
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": email, "role": "admin" }),
    )
    .await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let o = origin(&t);
    let client = register(&h, &o).await;
    let p = pkce();
    let b = Browser::new(&h);
    let consent = to_consent(&b, &o, &client, "crm", &p).await;
    let done = decide(&b, &consent, "approve").await;
    let code = query(done.location.as_ref().unwrap())["code"].clone();
    assert_eq!(exchange(&h, &o, &client, &code, &p).await.0, 200);
    let (s, v) = exchange(&h, &o, &client, &code, &p).await;
    assert_eq!((s, v["error"].clone()), (400, json!("invalid_grant")));
    // The consent request is spent too.
    let again = decide(&b, &consent, "approve").await;
    assert_eq!(again.status, 400, "{}", again.body);
}

#[tokio::test]
async fn token_from_acme_refused_at_globex() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let (a, g) = (tenant(&h).await, tenant(&h).await);
    let email = format!("{}@acme.test", uniq("a"));
    for t in [&a, &g] {
        h.ok(
            Method::POST,
            &format!("/tenants/{t}/members"),
            json!({ "email": email, "role": "admin" }),
        )
        .await;
    }
    let (_, access) = connect(&h, &idp, &a, &email, "crm").await;
    assert_eq!(mcp_status(&h, &a, "crm", &access).await, 200);
    assert_eq!(mcp_status(&h, &g, "crm", &access).await, 401);
}

#[tokio::test]
async fn client_from_acme_unknown_at_globex() {
    let Some((h, _)) = setup().await else {
        return;
    };
    let (a, g) = (tenant(&h).await, tenant(&h).await);
    let client = register(&h, &origin(&a)).await;
    let b = Browser::new(&h);
    let page = b
        .follow_idp(&authorize_url(&origin(&g), &client, "crm", &pkce()))
        .await;
    assert_eq!(page.status, 400, "{}", page.body);
    assert!(page.body.contains("unknown client_id"), "{}", page.body);
    // Nor can it use the token endpoint there.
    let (s, _, _) = call(
        &h,
        Method::POST,
        &format!("{}/oauth/token", origin(&g)),
        None,
        Some(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", "x"),
            ("client_id", &client),
        ]),
    )
    .await;
    assert_eq!(s, 401);
}

#[tokio::test]
async fn member_limited_to_projects() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("a"));
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": email, "role": "member", "projects": ["crm"] }),
    )
    .await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let o = origin(&t);
    let client = register(&h, &o).await;
    let b = Browser::new(&h);
    let page = to_consent(&b, &o, &client, "billing", &pkce()).await;
    assert_eq!(page.status, 403, "{}", page.body);
    assert!(!page.body.contains("name=\"csrf\""));
    let ok = to_consent(&b, &o, &client, "crm", &pkce()).await;
    assert_eq!(ok.status, 200, "{}", ok.body);
}

#[tokio::test]
async fn removed_member_cant_approve() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("a"));
    let m = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/members"),
            json!({ "email": email, "role": "admin" }),
        )
        .await;
    let (b, access) = connect(&h, &idp, &t, &email, "crm").await;
    assert_eq!(mcp_status(&h, &t, "crm", &access).await, 200);
    // A second consent page is open when the member is removed.
    let o = origin(&t);
    let client = register(&h, &o).await;
    let consent = to_consent(&b, &o, &client, "crm", &pkce()).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    h.ok(
        Method::DELETE,
        &format!("/tenants/{t}/members/{}", m["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    let r = decide(&b, &consent, "approve").await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(mcp_status(&h, &t, "crm", &access).await, 401);
}

#[tokio::test]
async fn register_is_rate_limited() {
    let Some((h, _)) = setup().await else {
        return;
    };
    let o = origin(&tenant(&h).await);
    let body = json!({ "client_name": "x", "redirect_uris": [REDIRECT], "token_endpoint_auth_method": "none" });
    for i in 0..10 {
        let (s, _, b) = call(
            &h,
            Method::POST,
            &format!("{o}/oauth/register"),
            Some(body.clone()),
            None,
        )
        .await;
        assert_eq!(s, 201, "{i}: {b}");
    }
    let (s, hd, _) = call(
        &h,
        Method::POST,
        &format!("{o}/oauth/register"),
        Some(body),
        None,
    )
    .await;
    assert_eq!(s, 429);
    assert!(hd.contains_key("retry-after"));
}

#[tokio::test]
async fn redirect_host_allowlist() {
    let Some((h, _)) = setup().await else {
        return;
    };
    let t = uniq("t");
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": t, "name": t, "policy": { "oauth": { "redirect_hosts": ["claude.ai"] } } }),
    )
    .await;
    let o = origin(&t);
    let (s, _, b) = call(&h, Method::POST, &format!("{o}/oauth/register"),
        Some(json!({ "redirect_uris": ["https://evil.example/cb"], "token_endpoint_auth_method": "none" })), None).await;
    assert_eq!(s, 400, "{b}");
    assert!(b.contains("invalid_redirect_uri"));
    register(&h, &o).await;
    let pol = h
        .ok(Method::GET, &format!("/tenants/{t}"), Value::Null)
        .await;
    assert_eq!(
        pol["policy"]["oauth"]["redirect_hosts"],
        json!(["claude.ai"])
    );
}

#[tokio::test]
async fn register_limit_is_per_client_behind_a_trusted_proxy() {
    let Some((h, _)) = setup().await else {
        return;
    };
    // The test harness trusts 127.0.0.1 as a proxy.
    let host = format!("{BASE}/t/{}", tenant(&h).await);
    let body = json!({ "client_name": "x", "redirect_uris": [REDIRECT], "token_endpoint_auth_method": "none" });
    let reg = |from: &'static str| {
        h.http(&host)
            .post(h.url(&host, "/oauth/register"))
            .header("x-forwarded-for", format!("198.51.100.7, {from}"))
            .json(&body)
            .send()
    };
    for _ in 0..10 {
        assert_eq!(reg("203.0.113.1").await.unwrap().status().as_u16(), 201);
    }
    assert_eq!(reg("203.0.113.1").await.unwrap().status().as_u16(), 429);
    // Someone else behind the same proxy isn't held back.
    assert_eq!(reg("203.0.113.2").await.unwrap().status().as_u16(), 201);
}

/// A waiting call outlives its access token (apps replace those), but not
/// the sign-in behind it.
#[tokio::test]
async fn approved_calls_check_the_sign_in_again() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let ts = h.tenant_store(&t).await;
    let project = ts.get_project_by_slug("crm").await.unwrap().id;
    // The upstream is never reached (private addresses are blocked): a call
    // that runs fails on that, not on approval.
    let input = serde_json::from_value(json!({
        "name": "refund", "description": "Refunds", "require_approval": true,
        "kind": { "type": "http", "method": "POST", "base_url": "http://127.0.0.1:9", "path_template": "/x" }
    }))
    .unwrap();
    ts.create_tool(project, &input).await.unwrap();
    h.state.changes.notify(project);
    let email = format!("{}@acme.test", uniq("ann"));
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": email, "role": "member" }),
    )
    .await;
    let (_b, access) = connect(&h, &idp, &t, &email, "crm").await;
    for ended in [false, true] {
        let c = h.connect(&t, "crm", &access).await;
        let running = tokio::spawn(async move { hosted_common::call(&c, "refund").await });
        let id = hosted_common::waiting_approval(&ts).await;
        if ended {
            let g = ts.list_tenant_grants().await.unwrap().remove(0);
            ts.delete_oauth_grant(project, g.id).await.unwrap();
        }
        hosted_common::approve(&ts, id).await;
        let (_, text) = running.await.unwrap();
        assert_eq!(text.contains("the caller lost access"), ended, "{text}");
        assert_eq!(text.starts_with("Not run"), ended, "{text}");
    }
}

// ---- the pages people see --------------------------------------------------------

/// Registers an app called `name` that is sent back to `redirect`.
async fn register_as(h: &Hosted, origin: &str, name: &str) -> String {
    let url = format!("{origin}/oauth/register");
    let body = json!({ "client_name": name, "redirect_uris": [REDIRECT], "token_endpoint_auth_method": "none" });
    let (s, _, body) = call(h, Method::POST, &url, Some(body), None).await;
    assert_eq!(s, 201, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    v["client_id"].as_str().unwrap().to_owned()
}

fn unescape(s: &str) -> String {
    s.replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The hidden values of a page's form.
fn kept(page: &Page) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in page.body.split("<input type=\"hidden\" name=\"").skip(1) {
        let (name, rest) = part.split_once("\" value=\"").unwrap();
        let value = rest.split_once('"').unwrap().0;
        out.push((name.to_owned(), unescape(value)));
    }
    out
}

/// Fills in the shared sign-in page `b` is on and goes where it leads.
async fn sign_in_on(b: &Browser, page: &Page, login: &str) -> Page {
    let r = submit(b, page, login, PW).await;
    assert_eq!(r.status, 303, "{}", r.body);
    b.follow(r.location.as_deref().unwrap()).await
}

async fn submit(b: &Browser, page: &Page, login: &str, pw: &str) -> Page {
    let kept = kept(page);
    let mut f: Vec<(&str, &str)> = kept.iter().map(|(k, v)| (&**k, &**v)).collect();
    f.extend([("login", login), ("password", pw)]);
    post(b, "https://mcp.test/login", &f).await
}

/// The address of the link called `text`.
fn link(page: &Page, text: &str) -> String {
    let end = page
        .body
        .find(&format!(">{text}</a>"))
        .unwrap_or_else(|| panic!("no {text} in {}", page.body));
    let start = page.body[..end].rfind("href=\"").unwrap() + 6;
    let href = page.body[start..].split('"').next().unwrap();
    page.url.join(&unescape(href)).unwrap().into()
}

/// A tenant with a user `ravi-{tenant}` who can sign in.
async fn with_user(h: &Hosted) -> (String, String) {
    let t = tenant(h).await;
    let login = format!("ravi-{t}");
    h.person(&t, &login, Some(PW)).await;
    (t, login)
}

#[tokio::test]
async fn connect_from_start_to_finish() {
    let Some((h, _idp)) = setup().await else {
        return;
    };
    let (t, login) = with_user(&h).await;
    let o = origin(&t);
    let b = Browser::new(&h);
    // Signed out first; the second app finds them signed in.
    for signed_in in [false, true] {
        let client = register(&h, &o).await;
        let p = pkce();
        let page = b.follow(&authorize_url(&o, &client, "crm", &p)).await;
        let consent = if signed_in {
            page
        } else {
            assert_eq!(page.url.path(), "/login");
            sign_in_on(&b, &page, &login).await
        };
        assert!(
            consent.body.contains("Allow Claude to use your tools?"),
            "{}",
            consent.body
        );
        let done = decide(&b, &consent, "approve").await;
        assert_eq!(done.status, 303, "{}", done.body);
        let code = query(done.location.as_ref().unwrap())["code"].clone();
        let (s, tok) = exchange(&h, &o, &client, &code, &p).await;
        assert_eq!(s, 200, "{tok}");
        let c = h
            .connect(&t, "crm", tok["access_token"].as_str().unwrap())
            .await;
        c.list_all_tools().await.unwrap();
    }
    // Administrators can tell whose apps they are, though there is no email.
    let grants = h
        .ok(Method::GET, &format!("/tenants/{t}/grants"), Value::Null)
        .await;
    assert_eq!(grants[0]["subject_email"], Value::Null);
    assert_eq!(grants[0]["subject_login"], json!(login));
}

#[tokio::test]
async fn sign_in_names_the_app_and_host() {
    let Some((h, _idp)) = setup().await else {
        return;
    };
    let (t, login) = with_user(&h).await;
    let o = origin(&t);
    let client = register(&h, &o).await;
    let b = Browser::new(&h);
    let page = b.follow(&authorize_url(&o, &client, "crm", &pkce())).await;
    let named = |p: &Page| {
        p.body.contains("Sign in to connect Claude")
            && p.body.contains("You'll go back to <b>claude.ai</b>")
    };
    assert!(named(&page), "{}", page.body);
    // Still there after a mistake, and on the tenant's own page.
    let wrong = submit(&b, &page, &login, "not the password").await;
    assert_eq!(wrong.status, 401);
    assert!(named(&wrong), "{}", wrong.body);
    let next = kept(&page)
        .into_iter()
        .find(|(k, _)| k == "next")
        .unwrap()
        .1;
    let own = b.get(&format!("{o}/auth/login?here=1&next={next}")).await;
    assert!(named(&own), "{}", own.body);

    // Another tenant's request, an invented one and a used one name nothing.
    let other = tenant(&h).await;
    let consent = sign_in_on(&b, &page, &login).await;
    decide(&b, &consent, "deny").await;
    for (site, next) in [
        (&other, next.clone()),
        (&t, "/oauth/consent/invented".into()),
        (&t, format!("{next}/x")),
        (&t, next),
    ] {
        let url = format!("https://mcp.test/login?site={site}&next={next}");
        let page = b.get(&url).await;
        assert_eq!(page.status, 200);
        assert!(!page.body.contains("to connect"), "{url}: {}", page.body);
        assert!(!page.body.contains("claude.ai"), "{url}: {}", page.body);
    }
}

#[tokio::test]
async fn allow_page_shows_the_username() {
    let Some((h, idp)) = setup().await else {
        return;
    };
    let (t, login) = with_user(&h).await;
    let o = origin(&t);
    let client = register(&h, &o).await;
    let b = Browser::new(&h);
    let page = b.follow(&authorize_url(&o, &client, "crm", &pkce())).await;
    let consent = sign_in_on(&b, &page, &login).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    assert!(consent.body.contains(&login), "{}", consent.body);
    let tid = h.tenant_id(&t).await.0.to_string();
    assert!(!consent.body.contains(&tid), "no internal id");
    assert!(consent.body.contains("Sends you back to"));
    assert!(consent.body.contains("claude.ai"));
    let csp = consent.headers["content-security-policy"].to_str().unwrap();
    assert!(!csp.contains("script-src"), "{csp}");
    assert!(!consent.body.contains("<script"));

    // Someone from an identity provider is shown by email, as before.
    let email = format!("{}@acme.test", uniq("a"));
    let body = json!({ "email": email, "role": "member" });
    h.ok(Method::POST, &format!("/tenants/{t}/members"), body)
        .await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let c = Browser::new(&h);
    let consent = to_consent(&c, &o, &client, "crm", &pkce()).await;
    assert!(consent.body.contains(&email), "{}", consent.body);
}

#[tokio::test]
async fn switch_account_returns_to_the_same_request() {
    let Some((h, _idp)) = setup().await else {
        return;
    };
    let (t, login) = with_user(&h).await;
    let sam = format!("sam-{t}");
    h.person(&t, &sam, Some(PW)).await;
    let o = origin(&t);
    let client = register(&h, &o).await;
    let b = Browser::new(&h);
    let p = pkce();
    let page = b.follow(&authorize_url(&o, &client, "crm", &p)).await;
    let consent = sign_in_on(&b, &page, &login).await;
    let again = b.follow(&link(&consent, "Switch account")).await;
    assert_eq!(again.url.path(), "/login", "{}", again.body);
    assert!(again.body.contains("Sign in to connect Claude"));
    let second = sign_in_on(&b, &again, &sam).await;
    assert_eq!(second.url, consent.url);
    assert!(second.body.contains(&sam), "{}", second.body);

    // The first account's page is still open in another tab.
    let r = decide(&b, &consent, "approve").await;
    assert_eq!(r.status, 403, "{}", r.body);
    let done = decide(&b, &second, "approve").await;
    assert_eq!(done.status, 303, "{}", done.body);
    let code = query(done.location.as_ref().unwrap())["code"].clone();
    assert_eq!(exchange(&h, &o, &client, &code, &p).await.0, 200);
}

/// An account of another tenant can't allow the app, so say so instead of
/// opening that tenant's portal and leaving the app waiting.
#[tokio::test]
async fn an_account_of_another_tenant_is_told_why() {
    let Some((h, _idp)) = setup().await else {
        return;
    };
    let ((t, login), (other, theirs)) = (with_user(&h).await, with_user(&h).await);
    let o = origin(&t);
    let client = register(&h, &o).await;
    let b = Browser::new(&h);
    let page = b.follow(&authorize_url(&o, &client, "crm", &pkce())).await;
    let told = submit(&b, &page, &theirs, PW).await;
    assert_eq!(told.status, 403, "{}", told.body);
    for says in [
        "That account is for another organization",
        &format!("You signed in as <b>{theirs}</b>, which belongs to <b>Acme {other}</b>."),
        &format!("Claude is connecting to <b>Acme {t}</b>."),
    ] {
        assert!(told.body.contains(says), "{says}: {}", told.body);
    }
    assert_eq!(
        link(&told, "Go to your portal"),
        format!("{}/", origin(&other))
    );
    // It started no session, there or here.
    for site in [&other, &t] {
        let me = b.get(&format!("{}/auth/me", origin(site))).await;
        assert_eq!(me.status, 401, "{site}");
    }
    // A wrong password still says nothing about the account.
    let wrong = submit(&b, &page, &theirs, "not the password").await;
    assert_eq!(wrong.status, 401);
    assert!(!wrong.body.contains(&format!("Acme {other}")));

    // The same request goes on with the right account.
    let again = b.follow(&link(&told, "Use a different account")).await;
    assert!(again.body.contains("Sign in to connect Claude"));
    let consent = sign_in_on(&b, &again, &login).await;
    assert!(consent.body.contains("Allow Claude to use your tools?"));
}

#[tokio::test]
async fn no_access_and_expired_pages() {
    let Some((h, _idp)) = setup().await else {
        return;
    };
    let (t, login) = with_user(&h).await;
    let ts = h.tenant_store(&t).await;
    let crm = ts.get_project_by_slug("crm").await.unwrap().id;
    let user = &ts.list_users().await.unwrap()[0];
    let only_crm = forge_store::TenantUserPatch {
        contact_email: None,
        display_name: None,
        projects: Some(Some(vec![crm])),
    };
    ts.update_user(user.id, &only_crm).await.unwrap();
    let o = origin(&t);
    let client = register(&h, &o).await;
    let b = Browser::new(&h);
    let page = b
        .follow(&authorize_url(&o, &client, "billing", &pkce()))
        .await;
    let page = sign_in_on(&b, &page, &login).await;
    assert_eq!(page.status, 403, "{}", page.body);
    for says in [
        "You can&#39;t use this server",
        &format!(
            "You're signed in as <b>{login}</b>, but you don't have access to <b>billing</b>."
        ),
        "Ask your administrator",
        "Then connect again",
    ] {
        assert!(page.body.contains(says), "{says}: {}", page.body);
    }
    assert_eq!(link(&page, "Go to your portal"), format!("{o}/"));
    let switch = b.follow(&link(&page, "Switch account")).await;
    assert!(switch.body.contains("Sign in to connect Claude"));

    let page = b.get(&format!("{o}/oauth/consent/invented")).await;
    assert_eq!(page.status, 400);
    for says in [
        "This request has expired",
        "Requests last 10 minutes and work once.",
        "Go back to your app",
        "Check Connected apps in your portal.",
    ] {
        assert!(page.body.contains(says), "{says}: {}", page.body);
    }
}

/// Requests that can't go back to the app get a page in the same look.
#[tokio::test]
async fn bad_requests_get_a_page() {
    let Some((h, _idp)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let b = Browser::new(&h);
    let url = authorize_url(&origin(&t), "unknown", "crm", &pkce());
    let page = b.get(&url).await;
    assert_eq!(page.status, 400);
    assert!(
        page.body.contains("This app can&#39;t connect"),
        "{}",
        page.body
    );
    assert!(page.body.contains("color-scheme:light"), "{}", page.body);
    assert!(page.body.contains(&format!("Acme {t}")), "{}", page.body);
}

#[tokio::test]
async fn strange_app_names_are_escaped() {
    let Some((h, _idp)) = setup().await else {
        return;
    };
    let (t, login) = with_user(&h).await;
    let o = origin(&t);
    let markup = "<img src=x onerror=alert(1)>\"'&";
    for name in [markup, &"W".repeat(300)] {
        let client = register_as(&h, &o, name).await;
        let b = Browser::new(&h);
        let page = b.follow(&authorize_url(&o, &client, "crm", &pkce())).await;
        let consent = sign_in_on(&b, &page, &login).await;
        for p in [&page, &consent] {
            assert_eq!(p.status, 200, "{}", p.body);
            assert!(!p.body.contains("<img src=x"), "{}", p.body);
            assert!(p.body.contains("claude.ai"));
            assert!(!p.body.contains(&"W".repeat(101)), "cut to 100");
        }
        if name == markup {
            assert!(consent.body.contains("&lt;img src=x"), "{}", consent.body);
        }
    }
}

// ---- client ID documents -------------------------------------------------------------

/// A server that takes client ID documents, from a mock site too.
async fn setup_docs() -> Option<(Hosted, MockIdp)> {
    let (h, idp) = setup().await?;
    let mut state = h.state.clone();
    state.client_docs = Some(std::sync::Arc::new(
        mcp_forge::client_docs::ClientDocs::for_tests(),
    ));
    Some((h.restart_with(state).await, idp))
}

async fn app_site(name: &str, redirect: &str) -> (MockServer, String) {
    let m = MockServer::start().await;
    let id = format!("{}/client.json", m.uri());
    let doc = json!({ "client_id": id, "client_name": name, "redirect_uris": [redirect] });
    Mock::given(path("/client.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(doc))
        .mount(&m)
        .await;
    (m, id)
}

/// The status and page of an authorize request, `from` an address.
async fn authorize(h: &Hosted, t: &str, client: &str, redirect: &str, from: &str) -> (u16, String) {
    let url = authorize_url(&origin(t), client, "crm", &pkce()).replace(
        &url::form_urlencoded::byte_serialize(REDIRECT.as_bytes()).collect::<String>(),
        &url::form_urlencoded::byte_serialize(redirect.as_bytes()).collect::<String>(),
    );
    let u = url::Url::parse(&url).unwrap();
    let r = reqwest::Client::builder()
        .resolve(BASE, h.addr)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(h.url(BASE, &u[url::Position::BeforePath..]))
        .header("x-forwarded-for", from)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

#[tokio::test]
async fn connects_with_a_document() {
    let Some((h, idp)) = setup_docs().await else {
        return;
    };
    let (_site, id) = app_site("Doc <b>app</b>", REDIRECT).await;
    // The same app in two tenants.
    for _ in 0..2 {
        let t = tenant(&h).await;
        let o = origin(&t);
        let email = format!("{}@acme.test", uniq("doc"));
        h.ok(
            Method::POST,
            &format!("/tenants/{t}/members"),
            json!({ "email": email, "role": "member" }),
        )
        .await;
        idp.sign_in_as(&uniq("sub"), Some(&email), true);
        let p = pkce();
        let b = Browser::new(&h);
        let consent = to_consent(&b, &o, &id, "crm", &p).await;
        assert_eq!(consent.status, 200, "{}", consent.body);
        assert!(consent.body.contains("Doc &lt;b&gt;app&lt;/b&gt;"));
        assert!(!consent.body.contains("Doc <b>"), "{}", consent.body);
        assert!(
            consent
                .body
                .contains("<dt>App's site</dt><dd>127.0.0.1</dd>"),
            "{}",
            consent.body
        );
        assert!(!consent.body.contains("an app on this computer"));
        let done = decide(&b, &consent, "approve").await;
        let code = query(done.location.as_ref().unwrap())["code"].clone();
        let (s, tok) = exchange(&h, &o, &id, &code, &p).await;
        assert_eq!(s, 200, "{tok}");
        assert_eq!(
            mcp_status(&h, &t, "crm", tok["access_token"].as_str().unwrap()).await,
            200
        );
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", tok["refresh_token"].as_str().unwrap()),
            ("client_id", id.as_str()),
        ];
        let token = format!("{o}/oauth/token");
        let mut signed = form.to_vec();
        signed.push(("client_assertion", "a.b.c"));
        let (s, _, body) = call(&h, Method::POST, &token, None, Some(&signed)).await;
        assert_eq!(s, 401, "{body}");
        let (s, _, body) = call(&h, Method::POST, &token, None, Some(&form)).await;
        assert_eq!(s, 200, "{body}");
    }
}

#[tokio::test]
async fn consent_warns_about_a_local_app() {
    let Some((h, idp)) = setup_docs().await else {
        return;
    };
    let t = tenant(&h).await;
    let email = format!("{}@acme.test", uniq("loc"));
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": email, "role": "member" }),
    )
    .await;
    idp.sign_in_as(&uniq("sub"), Some(&email), true);
    let (_site, id) = app_site("Claude Code", "http://localhost/callback").await;
    let url = authorize_url(&origin(&t), &id, "crm", &pkce()).replace(
        &url::form_urlencoded::byte_serialize(REDIRECT.as_bytes()).collect::<String>(),
        "http%3A%2F%2Flocalhost%3A3118%2Fcallback",
    );
    let page = Browser::new(&h).follow_idp(&url).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains(
            "role=\"note\">This sends you back to an app on this computer. Allow it only if you just started connecting it.</p>"
        ),
        "{}",
        page.body
    );
}

#[tokio::test]
async fn discovery_names_documents_only_when_on() {
    let Some((h, _)) = setup().await else {
        return;
    };
    let t = tenant(&h).await;
    let urls = [
        format!("{}/.well-known/oauth-authorization-server", origin(&t)),
        format!("https://{BASE}/.well-known/oauth-authorization-server/t/{t}"),
    ];
    let (_site, id) = app_site("App", REDIRECT).await;
    for u in &urls {
        let (_, _, body) = call(&h, Method::GET, u, None, None).await;
        assert!(!body.contains("client_id_metadata"), "{body}");
    }
    let (s, page) = authorize(&h, &t, &id, REDIRECT, "203.0.113.9").await;
    assert_eq!(s, 400);
    assert!(page.contains("registered here"), "{page}");
    let mut state = h.state.clone();
    state.client_docs = Some(std::sync::Arc::new(
        mcp_forge::client_docs::ClientDocs::guarded(),
    ));
    let h = h.restart_with(state).await;
    for u in &urls {
        let (_, _, body) = call(&h, Method::GET, u, None, None).await;
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["client_id_metadata_document_supported"], json!(true));
    }
}

#[tokio::test]
async fn redirect_hosts_apply_to_documents() {
    let Some((h, _)) = setup_docs().await else {
        return;
    };
    let t = tenant(&h).await;
    let cur = h
        .ok(Method::GET, &format!("/tenants/{t}"), Value::Null)
        .await;
    let mut policy = cur["policy"].clone();
    policy["oauth"] = json!({ "redirect_hosts": ["claude.ai"] });
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}"),
        json!({ "policy": policy }),
    )
    .await;
    for (redirect, ok) in [
        (REDIRECT, true),
        ("https://other.test/cb", false),
        ("http://localhost/callback", false),
    ] {
        let (_site, id) = app_site("App", redirect).await;
        let (s, page) = authorize(&h, &t, &id, redirect, "203.0.113.9").await;
        assert_eq!(s == 303, ok, "{redirect}: {s} {page}");
    }
}

#[tokio::test]
async fn fetches_are_limited_but_known_apps_pass() {
    let Some((h, _)) = setup_docs().await else {
        return;
    };
    let t = tenant(&h).await;
    let ts = h.tenant_store(&t).await;
    let (known_site, known) = app_site("Known", REDIRECT).await;
    let missing = MockServer::start().await;
    let from = "203.0.113.50";
    for i in 0..10 {
        let id = format!("{}/{i}", missing.uri());
        assert_eq!(authorize(&h, &t, &id, REDIRECT, from).await.0, 400);
    }
    assert_eq!(missing.received_requests().await.unwrap().len(), 10);
    let (s, page) = authorize(&h, &t, &known, REDIRECT, from).await;
    assert_eq!(s, 400);
    assert!(page.contains("Try again in a few minutes"), "{page}");
    assert!(known_site.received_requests().await.unwrap().is_empty());
    // Someone else isn't held back, and a known app passes even when over.
    assert_eq!(
        authorize(&h, &t, &known, REDIRECT, "203.0.113.51").await.0,
        303
    );
    ts.save_document_client(
        &known,
        "Known",
        &[REDIRECT.to_owned()],
        chrono::Utc::now() - chrono::Duration::hours(1),
    )
    .await
    .unwrap();
    assert_eq!(authorize(&h, &t, &known, REDIRECT, from).await.0, 303);
    // Registrations are counted apart.
    register(&h, &origin(&t)).await;
}

/// The Connect tab says which way apps identify themselves.
#[tokio::test]
async fn info_says_client_id_documents_are_on() {
    let Some((h, _idp)) = setup_docs().await else {
        return;
    };
    let t = tenant(&h).await;
    let info = h
        .ok(Method::GET, &format!("/tenants/{t}/api/info"), Value::Null)
        .await;
    assert_eq!(info["client_id_documents"], true, "{info}");
}
