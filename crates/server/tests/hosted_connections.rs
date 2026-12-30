//! Members connect their own upstream accounts from the portal
//! (per-person authorization-code connections).

mod hosted_common;

use hosted_common::browser::Browser;
use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

struct World {
    h: Hosted,
    t: String,
    tid: forge_core::TenantId,
    provider: MockServer,
}

/// A tenant whose project `shop` has tool `repos`, authorized per person
/// through `provider` (authorize, token and the API itself).
async fn world() -> Option<World> {
    let h = Hosted::start(env!("CARGO_CRATE_NAME"), true).await?;
    let provider = MockServer::start().await;
    let t = uniq("t");
    let created = h
        .ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let tid = forge_core::TenantId(created["id"].as_str().unwrap().parse().unwrap());
    let bundle = json!({
        "version": 1,
        "auth_configs": [{
            "name": "gh",
            "kind": {
                "type": "oauth2_authorization_code",
                "auth_url": format!("{}/authorize", provider.uri()),
                "token_url": format!("{}/token", provider.uri()),
                "client_id": "forge",
                "scopes": ["repo"]
            },
            "secret_ref": "env:GH_SECRET"
        }, {
            "name": "who",
            "kind": { "type": "identity_assertion", "header": "Authorization", "audience": "https://api.acme.test" },
            "secret_ref": "env:GH_SECRET"
        }],
        "tools": [{
            "name": "repos", "description": "My repos",
            "kind": { "type": "http", "method": "GET", "base_url": provider.uri(), "path_template": "/repos" },
            "auth": "gh"
        }, {
            "name": "whoami", "description": "Who am I upstream",
            "kind": { "type": "http", "method": "GET", "base_url": provider.uri(), "path_template": "/whoami" },
            "auth": "who"
        }]
    })
    .to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/secrets/GH_SECRET"),
        json!({ "value": "client-secret" }),
    )
    .await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}/projects/shop/tools/repos"),
        json!({ "enabled": true }),
    )
    .await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}/projects/shop/tools/whoami"),
        json!({ "enabled": true }),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/whoami"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ok": true })))
        .mount(&provider)
        .await;
    Mock::given(method("GET"))
        .and(path("/repos"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(["forge"])))
        .mount(&provider)
        .await;
    Some(World {
        h,
        t,
        tid,
        provider,
    })
}

/// A signed-in member: their browser, CSRF token, and an MCP access token
/// for `shop` on behalf of the same identity.
struct Person {
    b: Browser,
    subject: String,
    email: String,
    csrf: String,
    mcp: String,
}

impl World {
    fn api(&self, p: &str) -> String {
        format!("https://{BASE}/t/{}/portal/api{p}", self.t)
    }

    async fn person(&self) -> Person {
        let subject = uniq("sub");
        let email = format!("{subject}@acme.test");
        let link = self
            .h
            .ok(
                Method::POST,
                &format!("/tenants/{}/embed-sessions", self.t),
                json!({ "subject": subject, "email": email, "role": "member" }),
            )
            .await;
        let b = Browser::new(&self.h);
        let landed = b.follow(link["url"].as_str().unwrap()).await;
        assert!(landed.status < 400, "{}", landed.body);
        let (s, session) = b.api(Method::GET, &self.api("/session"), None, None).await;
        assert_eq!(s, 200, "{session}");
        let csrf = session["csrf"].as_str().unwrap().to_owned();
        let ident = self
            .h
            .state
            .store
            .operator()
            .upsert_identity("embed", &subject, None, None)
            .await
            .unwrap();
        let ts = self.h.state.store.tenant(self.tid);
        let shop = ts.get_project_by_slug("shop").await.unwrap();
        let (client, _) = ts
            .register_oauth_client("Claude", &["https://claude.ai/cb".into()], "none")
            .await
            .unwrap();
        let mcp = ts
            .create_oauth_grant(
                &client.client_id,
                shop.id,
                Some(&email),
                Some(ident.id),
                chrono::Duration::hours(1),
                chrono::Duration::days(30),
            )
            .await
            .unwrap()
            .access_token;
        Person {
            b,
            subject,
            email,
            csrf,
            mcp,
        }
    }

    async fn connections(&self, p: &Person) -> Vec<Value> {
        let (s, list) =
            p.b.api(Method::GET, &self.api("/connections"), None, None)
                .await;
        assert_eq!(s, 200, "{list}");
        list.as_array().unwrap().clone()
    }

    /// Starts Connect; returns the provider URL the browser is sent to.
    async fn start(&self, p: &Person, auth: &str) -> url::Url {
        let (s, r) =
            p.b.api(
                Method::POST,
                &self.api(&format!("/connections/{auth}/start")),
                None,
                Some(&p.csrf),
            )
            .await;
        assert_eq!(s, 200, "{r}");
        url::Url::parse(r["authorize_url"].as_str().unwrap()).unwrap()
    }

    /// The provider's token endpoint trades `code` for `token`.
    async fn token_for(&self, code: &str, token: &str) {
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains(format!("code={code}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": token, "token_type": "Bearer", "expires_in": 3600
            })))
            .mount(&self.provider)
            .await;
    }

    async fn calls_with(&self, token: &str) -> usize {
        self.provider
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| {
                r.url.path() == "/repos"
                    && r.headers
                        .get("authorization")
                        .is_some_and(|v| v == &format!("Bearer {token}"))
            })
            .count()
    }

    async fn token_requests(&self) -> usize {
        self.provider
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == "/token")
            .count()
    }
}

fn query(u: &url::Url, k: &str) -> String {
    u.query_pairs()
        .find(|(n, _)| n == k)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| panic!("{k} missing from {u}"))
}

/// Where the provider sends the browser back with `code`.
fn callback(authorize: &url::Url, code: &str) -> String {
    format!(
        "{}?state={}&code={code}",
        query(authorize, "redirect_uri"),
        query(authorize, "state")
    )
}

#[tokio::test]
async fn member_connects_and_calls_with_own_token() {
    let Some(w) = world().await else { return };
    let alice = w.person().await;
    let bob = w.person().await;
    let list = w.connections(&alice).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["name"], "gh");
    assert_eq!(list[0]["project"], "shop");
    assert_eq!(list[0]["connected"], false);
    let auth = list[0]["id"].as_str().unwrap().to_owned();

    // Connect needs the CSRF token.
    let (s, _) = alice
        .b
        .api(
            Method::POST,
            &w.api(&format!("/connections/{auth}/start")),
            None,
            None,
        )
        .await;
    assert_eq!(s, 403);

    let go = w.start(&alice, &auth).await;
    assert_eq!(go.path(), "/authorize");
    assert_eq!(query(&go, "client_id"), "forge");
    assert_eq!(
        query(&go, "redirect_uri"),
        format!("https://{BASE}/t/{}/portal/oauth/callback", w.t)
    );
    assert!(!query(&go, "code_challenge").is_empty());
    w.token_for("alice-code", "alice-up").await;
    let back = alice.b.get(&callback(&go, "alice-code")).await;
    assert_eq!(back.status, 303, "{}", back.body);
    assert_eq!(
        back.location,
        Some(format!("https://{BASE}/t/{}/#/connections", w.t))
    );
    let list = w.connections(&alice).await;
    assert_eq!(list[0]["connected"], true, "{list:?}");
    assert_eq!(w.connections(&bob).await[0]["connected"], false);
    // The token never reaches the browser.
    assert!(!serde_json::to_string(&list).unwrap().contains("alice-up"));

    let c = w.h.connect(&w.t, "shop", &alice.mcp).await;
    let (is_error, text) = call(&c, "repos").await;
    c.cancel().await.unwrap();
    assert!(!is_error, "{text}");
    assert_eq!(w.calls_with("alice-up").await, 1);

    let c = w.h.connect(&w.t, "shop", &bob.mcp).await;
    let (is_error, text) = call(&c, "repos").await;
    c.cancel().await.unwrap();
    assert!(is_error);
    assert!(text.contains("isn't connected yet"), "{text}");
    assert_eq!(
        w.calls_with("alice-up").await,
        1,
        "Bob never used Alice's token"
    );
}

#[tokio::test]
async fn callback_is_single_use_and_bound() {
    let Some(w) = world().await else { return };
    let alice = w.person().await;
    let bob = w.person().await;
    let auth = w.connections(&alice).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let go = w.start(&alice, &auth).await;
    w.token_for("the-code", "up-token").await;
    let url = callback(&go, "the-code");

    // Someone else's browser can't finish Alice's flow.
    let stolen = bob.b.get(&url).await;
    assert_eq!(stolen.status, 403, "{}", stolen.body);
    let signed_out = Browser::new(&w.h).get(&url).await;
    assert_eq!(signed_out.status, 401, "{}", signed_out.body);
    assert_eq!(w.token_requests().await, 0);
    assert_eq!(w.connections(&bob).await[0]["connected"], false);

    // Alice can, once.
    let ok = alice.b.get(&url).await;
    assert_eq!(ok.status, 303, "{}", ok.body);
    let again = alice.b.get(&url).await;
    assert_eq!(again.status, 400, "{}", again.body);
    assert!(again.body.contains("already used"), "{}", again.body);
    assert_eq!(w.token_requests().await, 1);

    // A made-up state goes nowhere.
    let bogus = alice
        .b
        .get(&format!(
            "https://{BASE}/t/{}/portal/oauth/callback?state=nope&code=x",
            w.t
        ))
        .await;
    assert_eq!(bogus.status, 400);
    // The problem pages are the tenant's own, and lead back to the portal.
    for p in [&stolen, &signed_out, &again, &bogus] {
        assert!(p.body.contains("<p class=\"t\">"), "{}", p.body);
        assert!(!p.body.contains("Back to mcp-forge"), "{}", p.body);
        let back = format!("href=\"/t/{}/#/connections\"", w.t);
        assert!(p.body.contains(&back), "{}", p.body);
    }
}

#[tokio::test]
async fn disconnect_forgets_token() {
    let Some(w) = world().await else { return };
    let alice = w.person().await;
    let auth = w.connections(&alice).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let go = w.start(&alice, &auth).await;
    w.token_for("c1", "first-up").await;
    assert_eq!(alice.b.get(&callback(&go, "c1")).await.status, 303);
    let c = w.h.connect(&w.t, "shop", &alice.mcp).await;
    let (is_error, text) = call(&c, "repos").await;
    assert!(!is_error, "{text}");

    let (s, _) = alice
        .b
        .api(
            Method::DELETE,
            &w.api(&format!("/connections/{auth}")),
            None,
            None,
        )
        .await;
    assert_eq!(s, 403, "disconnect needs the CSRF token");
    let (s, _) = alice
        .b
        .api(
            Method::DELETE,
            &w.api(&format!("/connections/{auth}")),
            None,
            Some(&alice.csrf),
        )
        .await;
    assert_eq!(s, 204);
    assert_eq!(w.connections(&alice).await[0]["connected"], false);
    // Not served from the cache either.
    let (is_error, text) = call(&c, "repos").await;
    c.cancel().await.unwrap();
    assert!(is_error);
    assert!(text.contains("isn't connected yet"), "{text}");
    assert_eq!(w.calls_with("first-up").await, 1);
    // An auth config of a project out of reach is not found.
    let (s, _) = alice
        .b
        .api(
            Method::POST,
            &w.api(&format!("/connections/{}/start", Uuid::new_v4())),
            None,
            Some(&alice.csrf),
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn connections_follow_project_reach() {
    let Some(w) = world().await else { return };
    w.h.ok(
        Method::POST,
        &format!("/tenants/{}/projects?dry_run=false", w.t),
        json!({ "slug": "other", "name": "Other", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    let alice = w.person().await;
    let auth = w.connections(&alice).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let carol = w.person().await;
    let members =
        w.h.ok(
            Method::GET,
            &format!("/tenants/{}/members", w.t),
            Value::Null,
        )
        .await;
    let id = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["email"] == json!(carol.email))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    w.h.ok(
        Method::PATCH,
        &format!("/tenants/{}/members/{id}", w.t),
        json!({ "projects": ["other"] }),
    )
    .await;
    assert!(w.connections(&carol).await.is_empty());
    let (s, _) = carol
        .b
        .api(
            Method::POST,
            &w.api(&format!("/connections/{auth}/start")),
            None,
            Some(&carol.csrf),
        )
        .await;
    assert_eq!(s, 404);
}

fn b64(s: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .unwrap()
}

/// Checks `jwt` against the server's JWKS and returns its claims.
async fn verify(h: &Hosted, jwt: &str) -> Value {
    let set: Value = h
        .http(BASE)
        .get(h.url(BASE, "/.well-known/jwks.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut parts = jwt.split('.');
    let (hd, p, s) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let header: Value = serde_json::from_slice(&b64(hd)).unwrap();
    let key = set["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["kid"] == header["kid"])
        .expect("published key");
    let mut point = vec![4u8];
    point.extend(b64(key["x"].as_str().unwrap()));
    point.extend(b64(key["y"].as_str().unwrap()));
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, &point)
        .verify(format!("{hd}.{p}").as_bytes(), &b64(s))
        .expect("signature verifies");
    serde_json::from_slice(&b64(p)).unwrap()
}

/// One member, signed in on the portal and in an AI app: their own
/// connected account on one tool, a signed assertion naming them on the
/// other.
#[tokio::test]
async fn upstream_identity_end_to_end() {
    let Some(w) = world().await else { return };
    let priya = w.person().await;
    let auth = w.connections(&priya).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let go = w.start(&priya, &auth).await;
    w.token_for("priya-code", "priya-gh").await;
    assert_eq!(priya.b.get(&callback(&go, "priya-code")).await.status, 303);

    let c = w.h.connect(&w.t, "shop", &priya.mcp).await;
    for tool in ["repos", "whoami"] {
        let (is_error, text) = call(&c, tool).await;
        assert!(!is_error, "{tool}: {text}");
    }
    c.cancel().await.unwrap();

    assert_eq!(w.calls_with("priya-gh").await, 1);
    let reqs = w.provider.received_requests().await.unwrap();
    let who = reqs.iter().find(|r| r.url.path() == "/whoami").unwrap();
    let jwt = who.headers["authorization"]
        .to_str()
        .unwrap()
        .strip_prefix("Bearer ")
        .unwrap();
    let claims = verify(&w.h, jwt).await;
    // An embed person can't pass for someone at a real IdP.
    assert_eq!(claims["sub"], format!("embed|{}", priya.subject));
    assert_eq!(claims["email"], priya.email.as_str());
    assert_eq!(claims["aud"], "https://api.acme.test");
    assert_eq!(claims["iss"], format!("https://{BASE}"));
    assert_eq!(claims["tenant"], w.t.as_str());
    assert_eq!(claims["project"], "shop");
    assert_eq!(claims["tool"], "whoami");
    // Neither the upstream token nor the assertion reaches the call log.
    let ts = w.h.state.store.tenant(w.tid);
    let shop = ts.get_project_by_slug("shop").await.unwrap();
    let calls = ts
        .list_calls(shop.id, &forge_store::CallFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(calls.len(), 2);
    let logged = serde_json::to_string(&calls).unwrap();
    assert!(!logged.contains("priya-gh") && !logged.contains(jwt));
}

/// Review fix: a member who is removed leaves no upstream tokens behind.
#[tokio::test]
async fn removing_a_member_forgets_their_tokens() {
    let Some(w) = world().await else { return };
    let gone = w.person().await;
    let auth = w.connections(&gone).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let go = w.start(&gone, &auth).await;
    w.token_for("gone-code", "gone-up").await;
    assert_eq!(gone.b.get(&callback(&go, "gone-code")).await.status, 303);
    let ident =
        w.h.state
            .store
            .operator()
            .upsert_identity("embed", &gone.subject, None, None)
            .await
            .unwrap();
    let ts = w.h.state.store.tenant(w.tid);
    let auth_id: Uuid = auth.parse().unwrap();
    assert!(ts.person_token(auth_id, ident.id).await.unwrap().is_some());
    let members =
        w.h.ok(
            Method::GET,
            &format!("/tenants/{}/members", w.t),
            Value::Null,
        )
        .await;
    let id = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["email"] == json!(gone.email))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s, _) =
        w.h.api(
            Method::DELETE,
            &format!("/tenants/{}/members/{id}", w.t),
            hosted_common::BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 204);
    assert!(ts.person_token(auth_id, ident.id).await.unwrap().is_none());
}

/// Review fix: a disconnect or reconnect on another node (the stored token
/// gone or replaced, this node's cache untouched) takes effect here at once.
#[tokio::test]
async fn token_changes_elsewhere_beat_the_cache() {
    let Some(w) = world().await else { return };
    let alice = w.person().await;
    let auth = w.connections(&alice).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let go = w.start(&alice, &auth).await;
    w.token_for("a1", "first-up").await;
    assert_eq!(alice.b.get(&callback(&go, "a1")).await.status, 303);
    let c = w.h.connect(&w.t, "shop", &alice.mcp).await;
    assert!(!call(&c, "repos").await.0);
    assert_eq!(w.calls_with("first-up").await, 1);

    let ident =
        w.h.state
            .store
            .operator()
            .upsert_identity("embed", &alice.subject, None, None)
            .await
            .unwrap();
    let ts = w.h.state.store.tenant(w.tid);
    let auth_id: Uuid = auth.parse().unwrap();
    // "Another node" reconnects Alice with a different account.
    let newer = forge_store::OAuthToken {
        access_token: "second-up".into(),
        refresh_token: None,
        expires_at: Some(chrono::Utc::now() + chrono::Duration::hours(1)),
        scope: None,
        connected_at: chrono::Utc::now() + chrono::Duration::seconds(1),
        connected_by: None,
    };
    w.h.state
        .exec
        .tokens
        .put(&ts, auth_id, Some(ident.id), &newer)
        .await
        .unwrap();
    assert!(!call(&c, "repos").await.0);
    assert_eq!(
        w.calls_with("second-up").await,
        1,
        "the new connection is used"
    );
    // Expired: refreshed here, and the refreshed token is cached.
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("refresh_token=rt-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "refreshed-up", "token_type": "Bearer", "expires_in": 3600
        })))
        .mount(&w.provider)
        .await;
    let expired = forge_store::OAuthToken {
        access_token: "second-up".into(),
        refresh_token: Some("rt-1".into()),
        expires_at: Some(chrono::Utc::now() - chrono::Duration::minutes(5)),
        ..newer.clone()
    };
    w.h.state
        .exec
        .tokens
        .put(&ts, auth_id, Some(ident.id), &expired)
        .await
        .unwrap();
    assert!(!call(&c, "repos").await.0);
    assert_eq!(w.calls_with("refreshed-up").await, 1);
    // ... then disconnects her.
    w.h.state
        .exec
        .tokens
        .delete(&ts, auth_id, Some(ident.id))
        .await
        .unwrap();
    let (is_error, text) = call(&c, "repos").await;
    c.cancel().await.unwrap();
    assert!(is_error);
    assert!(text.contains("isn't connected yet"), "{text}");
}

/// A client secret the operator manages and that can't be opened: neither
/// the page the provider sends the browser to nor a token refresh names it.
#[tokio::test]
async fn operator_client_secret_isnt_named() {
    let Some(w) = world().await else { return };
    let alice = w.person().await;
    let auth = w.connections(&alice).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Connected with a token that is due for a refresh right away.
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "old", "refresh_token": "again", "token_type": "Bearer", "expires_in": 0
        })))
        .mount(&w.provider)
        .await;
    let go = w.start(&alice, &auth).await;
    let back = alice.b.get(&callback(&go, "code-1")).await;
    assert_eq!(back.status, 303, "{}", back.body);

    let choice =
        json!({ "secrets": { "GH_SECRET": { "owner": "operator", "value": "sk-theirs" } } });
    let at = format!("/tenants/{}/projects/shop/secrets", w.t);
    w.h.ok(Method::PATCH, &at, choice).await;
    sqlx::query("UPDATE operator_secrets SET ciphertext = 'junk'::bytea WHERE tenant_id = $1")
        .bind(w.tid.0.to_string())
        .execute(forge_store::pg_test::operator_pool(&w.h.state.store))
        .await
        .unwrap();

    let c = w.h.connect(&w.t, "shop", &alice.mcp).await;
    let (is_error, text) = call(&c, "repos").await;
    c.cancel().await.unwrap();
    assert!(is_error, "{text}");
    assert_eq!(text, forge_core::WAITING_ON_PROVIDER);

    let go = w.start(&alice, &auth).await;
    let page = alice.b.get(&callback(&go, "code-2")).await;
    assert_eq!(page.status, 502, "{}", page.body);
    assert!(
        page.body.contains(forge_core::WAITING_ON_PROVIDER),
        "{}",
        page.body
    );
    for word in ["GH_SECRET", "couldn't be opened", "sk-theirs"] {
        assert!(!page.body.contains(word), "{word}: {}", page.body);
    }
}
