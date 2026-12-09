//! The Phase 3a ship criterion, over HTTP only: a person signs in through
//! the operator's identity provider (or an embed link) and connects an
//! MCP client to their tenant with OAuth, and only while they may.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::browser::{Browser, Page};
use hosted_common::mock_idp::MockIdp;
use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";

const TEMPLATE: &str = r#"version: 2
variables:
  api: { type: url, description: "The customer's API root" }
secrets:
  key: { description: "The customer's API key" }
auth_configs:
- name: crm
  kind: { type: api_key, location: header, name: x-api-key }
  secret_ref: "{{secret.key}}"
tools:
- name: list_items
  key: list
  description: List items
  auth: crm
  kind: { type: http, method: GET, base_url: "{{var.api}}", path_template: /items }
"#;

fn origin(t: &str) -> String {
    format!("https://{t}.{BASE}")
}

/// What an MCP client does before it opens a browser: finds the
/// authorization server from the 401, reads its metadata, registers.
struct Client {
    authorize: String,
    token: String,
    client_id: String,
}

async fn discover_and_register(h: &Hosted, t: &str) -> Client {
    let host = format!("{t}.{BASE}");
    let http = h.http(&host);
    let r = http
        .post(h.url(&host, "/mcp/crm"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let www = r.headers()["www-authenticate"].to_str().unwrap().to_owned();
    let meta_url = www
        .split("resource_metadata=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("resource_metadata in WWW-Authenticate")
        .to_owned();
    let path_of = |u: &str| {
        let u = url::Url::parse(u).unwrap();
        assert_eq!(u.host_str(), Some(host.as_str()), "{u}");
        u[url::Position::BeforePath..].to_owned()
    };
    let res: Value = http
        .get(h.url(&host, &path_of(&meta_url)))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["resource"], json!(format!("{}/mcp/crm", origin(t))));
    let issuer = res["authorization_servers"][0].as_str().unwrap().to_owned();
    let asm: Value = http
        .get(h.url(
            &host,
            &format!(
                "{}/.well-known/oauth-authorization-server",
                path_of(&issuer).trim_end_matches('/')
            ),
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(asm["issuer"], json!(issuer));
    let reg: Value = http
        .post(h.url(
            &host,
            &path_of(asm["registration_endpoint"].as_str().unwrap()),
        ))
        .json(
            &json!({ "client_name": "Claude", "redirect_uris": [REDIRECT],
                       "token_endpoint_auth_method": "none" }),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    Client {
        authorize: asm["authorization_endpoint"].as_str().unwrap().to_owned(),
        token: path_of(asm["token_endpoint"].as_str().unwrap()),
        client_id: reg["client_id"].as_str().unwrap().to_owned(),
    }
}

struct Attempt {
    url: String,
    verifier: String,
}

fn attempt(c: &Client, t: &str) -> Attempt {
    let verifier = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let mut u = url::Url::parse(&c.authorize).unwrap();
    u.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &c.client_id)
        .append_pair("redirect_uri", REDIRECT)
        .append_pair("state", "s")
        .append_pair(
            "code_challenge",
            &forge_exec_http::oauth::pkce_challenge(&verifier),
        )
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &format!("{}/mcp/crm", origin(t)));
    Attempt {
        url: u.into(),
        verifier,
    }
}

async fn approve(b: &Browser, consent: &Page) -> Page {
    let i = consent
        .body
        .find("name=\"csrf\" value=\"")
        .unwrap_or_else(|| panic!("no consent form: {}", consent.body))
        + 19;
    let csrf = &consent.body[i..i + consent.body[i..].find('"').unwrap()];
    b.send(
        Method::POST,
        consent.url.as_str(),
        Some(&[("csrf", csrf), ("decision", "approve")]),
    )
    .await
}

/// Approves on `consent` and exchanges the code; the access token.
async fn finish(
    h: &Hosted,
    t: &str,
    c: &Client,
    a: &Attempt,
    b: &Browser,
    consent: &Page,
) -> String {
    let done = approve(b, consent).await;
    assert_eq!(done.status, 303, "{}", done.body);
    let back = url::Url::parse(done.location.as_ref().unwrap()).unwrap();
    let code = back
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let host = format!("{t}.{BASE}");
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", REDIRECT),
            ("client_id", c.client_id.as_str()),
            ("code_verifier", a.verifier.as_str()),
        ])
        .finish();
    let tok: Value = h
        .http(&host)
        .post(h.url(&host, &c.token))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    tok["access_token"]
        .as_str()
        .unwrap_or_else(|| panic!("{tok}"))
        .to_owned()
}

async fn mcp_status(h: &Hosted, t: &str, bearer: &str) -> u16 {
    let host = format!("{t}.{BASE}");
    h.http(&host)
        .post(h.url(&host, "/mcp/crm"))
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

#[tokio::test]
async fn sign_in_and_connect_end_to_end() {
    let idp = MockIdp::start().await;
    let Some(h) = Hosted::start_with(env!("CARGO_CRATE_NAME"), true, Some(&idp)).await else {
        return;
    };
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/acme/items"))
        .and(header("x-api-key", "acme-secret"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "items": ["anvil"] })))
        .mount(&upstream)
        .await;

    // The operator: a template, two tenants, acme's project from it.
    h.ok(
        Method::POST,
        "/templates",
        json!({ "slug": "crm", "name": "CRM" }),
    )
    .await;
    h.ok(
        Method::POST,
        "/templates/crm/versions",
        json!({ "document": TEMPLATE }),
    )
    .await;
    h.ok(
        Method::POST,
        "/templates/crm/versions/1/publish",
        Value::Null,
    )
    .await;
    for t in ["acme", "globex"] {
        h.ok(
            Method::POST,
            "/tenants",
            json!({ "slug": t, "name": format!("{t} Inc") }),
        )
        .await;
        h.ok(
            Method::POST,
            &format!("/tenants/{t}/projects?dry_run=false"),
            json!({ "slug": "crm", "name": "CRM", "template": "crm",
                    "variables": { "api": format!("{}/{t}", upstream.uri()) } }),
        )
        .await;
    }
    h.ok(
        Method::PUT,
        "/tenants/acme/secrets/key",
        json!({ "value": "acme-secret" }),
    )
    .await;
    h.ok(
        Method::PATCH,
        "/tenants/acme/projects/crm/tools/list_items",
        json!({ "enabled": true }),
    )
    .await;
    let alice = h
        .ok(
            Method::POST,
            "/tenants/acme/members",
            json!({ "email": "Alice@Acme.test", "role": "member" }),
        )
        .await;
    h.ok(
        Method::POST,
        "/tenants/globex/members",
        json!({ "email": "alice@acme.test", "role": "member" }),
    )
    .await;

    // Alice connects Claude to acme's CRM.
    let c = discover_and_register(&h, "acme").await;
    idp.sign_in_as("alice-sub", Some("alice@acme.test"), true);
    let b = Browser::new(&h, &["acme", "globex"]);
    let a = attempt(&c, "acme");
    let consent = b.follow_idp(&a.url).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    assert!(consent.body.contains("Claude") && consent.body.contains("CRM"));
    let access = finish(&h, "acme", &c, &a, &b, &consent).await;
    let mcp = h.connect("acme", "crm", &access).await;
    let (err, text) = call(&mcp, "list_items").await;
    assert!(!err && text.contains("anvil"), "{text}");

    // Her token means nothing at globex, where she is also a member.
    assert_eq!(mcp_status(&h, "globex", &access).await, 401);

    // Bob isn't a member: he gets no consent form.
    let bob = Browser::new(&h, &["acme"]);
    idp.sign_in_as("bob-sub", Some("bob@elsewhere.test"), true);
    let refused = bob.follow_idp(&attempt(&c, "acme").url).await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert!(!refused.body.contains("name=\"csrf\""));

    // Carol arrives from the operator's app with an embed link, no IdP.
    let link = h
        .ok(
            Method::POST,
            "/tenants/acme/embed-sessions",
            json!({ "subject": "carol-in-app", "email": "carol@acme.test", "role": "member" }),
        )
        .await;
    let carol = Browser::new(&h, &["acme"]);
    let landed = carol.follow(link["url"].as_str().unwrap()).await;
    assert_eq!(landed.status, 200, "{}", landed.body);
    let a = attempt(&c, "acme");
    let consent = carol.follow(&a.url).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    // She loses the project while the consent page is open: approval is refused.
    let members = h
        .ok(Method::GET, "/tenants/acme/members", Value::Null)
        .await;
    let carol_id = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["email"] == json!("carol@acme.test"))
        .unwrap_or_else(|| panic!("Carol isn't listed by email: {members}"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    h.ok(
        Method::PATCH,
        &format!("/tenants/acme/members/{carol_id}"),
        json!({ "projects": [] }),
    )
    .await;
    assert_eq!(approve(&carol, &consent).await.status, 403);
    // Given it back, she can connect.
    h.ok(
        Method::PATCH,
        &format!("/tenants/acme/members/{carol_id}"),
        json!({ "projects": null }),
    )
    .await;
    let a = attempt(&c, "acme");
    let consent = carol.follow(&a.url).await;
    let carols = finish(&h, "acme", &c, &a, &carol, &consent).await;
    assert_eq!(mcp_status(&h, "acme", &carols).await, 200);

    // Alice is removed: her next call is refused; Carol's still works.
    h.ok(
        Method::DELETE,
        &format!("/tenants/acme/members/{}", alice["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert!(mcp
        .call_tool(rmcp::model::CallToolRequestParams::new("list_items"))
        .await
        .is_err());
    assert_eq!(mcp_status(&h, "acme", &access).await, 401);
    assert_eq!(mcp_status(&h, "acme", &carols).await, 200);
}
