//! The per-tenant OAuth server: discovery, registration, authorize →
//! sign-in → consent → code, tokens, and OAuth tokens on hosted `/mcp`.

mod hosted_common;

use hosted_common::browser::{Browser, Page};
use hosted_common::mock_idp::MockIdp;
use hosted_common::{Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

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
    format!("https://{t}.{BASE}")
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
    let host = format!("{t}.{BASE}");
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
    let b = Browser::new(h, &[t]);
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
    let host = format!("{t}.{BASE}");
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
    let b = Browser::new(&h, &[&t]);
    let consent = to_consent(&b, &o, &client, "crm", &p).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    assert_eq!(consent.url.host_str(), Some(format!("{t}.{BASE}").as_str()));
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
    let b = Browser::new(&h, &[&t]);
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
    let b = Browser::new(&h, &[&t]);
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
    let b = Browser::new(&h, &[&g]);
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
    let b = Browser::new(&h, &[&t]);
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
    let o = origin(&tenant(&h).await);
    let host = url::Url::parse(&o).unwrap().host_str().unwrap().to_owned();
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
