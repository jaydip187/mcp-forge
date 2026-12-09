//! Inbound methods (operator ceiling and tenant choice) on the MCP
//! endpoint, and access keys that act for their owner.
#![cfg(feature = "hosted")]

mod hosted_common;

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use forge_core::{InboundChoice, MemberRole, ProjectInput, TenantId};
use forge_store::{ApiKeyInput, KeyOwner, NewTenantUser, TenantStore, TenantUser};
use hosted_common::mock_idp::MockIdp;
use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

struct World {
    h: Hosted,
    idp: MockIdp,
    up: MockServer,
    t: String,
    tid: TenantId,
}

/// A tenant with project `shop` (tools `list_orders`, sending an identity
/// assertion, and `exchange_orders`, using token exchange) and an empty
/// project `other`. Every method is on until a test changes it.
async fn world() -> Option<World> {
    let idp = MockIdp::start().await;
    let (iss, jwks) = (idp.issuer(), format!("{}/jwks", idp.issuer()));
    let h = Hosted::start_args(env!("CARGO_CRATE_NAME"), true, None, |a| {
        a.external_as_issuer = Some(iss);
        a.external_as_jwks_url = Some(jwks);
    })
    .await?;
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "orders": [] })))
        .mount(&up)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "exchanged",
            "issued_token_type": "urn:ietf:params:oauth:token-type:access_token",
            "token_type": "Bearer", "expires_in": 300
        })))
        .mount(&up)
        .await;
    let t = uniq("t");
    let created = h
        .ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let tid = TenantId(created["id"].as_str().unwrap().parse().unwrap());
    let bundle = json!({
        "version": 1,
        "auth_configs": [
            { "name": "who",
              "kind": { "type": "identity_assertion", "audience": "https://api.example.com" },
              "secret_ref": "env:SVC_KEY" },
            { "name": "sts",
              "kind": { "type": "oauth2_token_exchange", "token_url": format!("{}/token", up.uri()),
                        "client_id": "forge" },
              "secret_ref": "env:SVC_KEY" }
        ],
        "tools": [
            { "name": "list_orders", "description": "Orders", "auth": "who",
              "kind": { "type": "http", "method": "GET", "base_url": up.uri(), "path_template": "/orders" } },
            { "name": "exchange_orders", "description": "Orders", "auth": "sts",
              "kind": { "type": "http", "method": "GET", "base_url": up.uri(), "path_template": "/orders" } }
        ]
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
        &format!("/tenants/{t}/secrets/SVC_KEY"),
        json!({ "value": "svc-secret-1" }),
    )
    .await;
    for tool in ["list_orders", "exchange_orders"] {
        h.ok(
            Method::PATCH,
            &format!("/tenants/{t}/projects/shop/tools/{tool}"),
            json!({ "enabled": true }),
        )
        .await;
    }
    h.state
        .store
        .tenant(tid)
        .create_project(&ProjectInput {
            name: "Other".into(),
            slug: Some("other".into()),
        })
        .await
        .unwrap();
    let w = World { h, idp, up, t, tid };
    w.methods([true; 3], [true; 3]).await;
    Some(w)
}

impl World {
    fn ts(&self) -> TenantStore {
        self.h.state.store.tenant(self.tid)
    }

    fn host(&self) -> String {
        format!("{}.{BASE}", self.t)
    }

    /// Sets the operator ceiling and the tenant choice, each as
    /// `[oauth, external_jwt, api_key]`.
    async fn methods(&self, ceiling: [bool; 3], choice: [bool; 3]) {
        let op = self.h.state.store.operator();
        let mut policy = op.get_tenant(self.tid).await.unwrap().policy;
        policy.inbound.oauth = ceiling[0];
        policy.inbound.external_jwt = ceiling[1];
        policy.inbound.api_key = ceiling[2];
        op.update_tenant(
            self.tid,
            &forge_store::TenantPatch {
                policy: Some(policy),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        self.ts()
            .set_inbound_choice(&InboundChoice {
                oauth: choice[0],
                external_jwt: choice[1],
                api_key: choice[2],
            })
            .await
            .unwrap();
    }

    async fn project(&self, slug: &str) -> Uuid {
        self.ts().get_project_by_slug(slug).await.unwrap().id
    }

    /// A key for `project` with `owner`.
    async fn key(&self, project: &str, owner: Option<KeyOwner>) -> String {
        let input = ApiKeyInput {
            name: uniq("k"),
            tools: None,
            expires_at: None,
        };
        let pid = self.project(project).await;
        self.ts()
            .create_api_key(pid, &input, Some("test"), owner)
            .await
            .unwrap()
            .1
    }

    async fn user(&self, projects: Option<Vec<&str>>) -> TenantUser {
        let projects = match projects {
            Some(p) => {
                let mut ids = Vec::new();
                for s in p {
                    ids.push(self.project(s).await);
                }
                Some(ids)
            }
            None => None,
        };
        self.ts()
            .add_user(
                &NewTenantUser {
                    login: uniq("dana-"),
                    display_name: "Dana".into(),
                    projects,
                },
                "test",
            )
            .await
            .unwrap()
    }

    /// An mcp-forge OAuth access token on `shop` for a new member.
    async fn oauth_token(&self) -> String {
        let ident = self
            .h
            .state
            .store
            .operator()
            .upsert_identity("https://idp.test", &uniq("idp|"), None, None)
            .await
            .unwrap();
        let ts = self.ts();
        ts.put_identity_member(&ident, MemberRole::Member, "test")
            .await
            .unwrap();
        let (client, _) = ts
            .register_oauth_client("Claude", &["https://claude.ai/cb".into()], "none")
            .await
            .unwrap();
        ts.create_oauth_grant(
            &client.client_id,
            self.project("shop").await,
            None,
            Some(ident.id),
            chrono::Duration::hours(1),
            chrono::Duration::days(30),
        )
        .await
        .unwrap()
        .access_token
    }

    /// A JWT from the deployment's external authorization server.
    fn external_jwt(&self) -> String {
        let now = chrono::Utc::now().timestamp();
        self.idp.mint(&json!({
            "iss": self.idp.issuer(), "sub": uniq("ext-"),
            "aud": format!("https://{}/mcp/shop", self.host()),
            "tenant": self.t, "iat": now, "exp": now + 300,
        }))
    }

    /// An MCP initialize with `bearer` on `shop`: status, headers, body.
    async fn init(&self, bearer: &str) -> (u16, reqwest::header::HeaderMap, String) {
        let host = self.host();
        let r = self
            .h
            .http(&host)
            .post(self.h.url(&host, "/mcp/shop"))
            .bearer_auth(bearer)
            .header("accept", "application/json, text/event-stream")
            .json(
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "t", "version": "1" } } }),
            )
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let headers = r.headers().clone();
        (status, headers, r.text().await.unwrap())
    }

    async fn status(&self, bearer: &str) -> u16 {
        self.init(bearer).await.0
    }

    /// Calls `tool` on `shop` with `bearer`: error flag and text.
    async fn call(&self, bearer: &str, tool: &str) -> (bool, String) {
        let c = self.h.connect(&self.t, "shop", bearer).await;
        let r = call(&c, tool).await;
        c.cancel().await.unwrap();
        r
    }

    /// Claims of the identity assertion the upstream received last.
    async fn last_assertion(&self) -> Value {
        let reqs = self.up.received_requests().await.unwrap();
        let jwt = reqs
            .iter()
            .rev()
            .find(|r| r.url.path() == "/orders")
            .unwrap()
            .headers["x-forge-identity"]
            .to_str()
            .unwrap()
            .to_owned();
        let p = jwt.split('.').nth(1).unwrap();
        serde_json::from_slice(&B64.decode(p).unwrap()).unwrap()
    }
}

#[tokio::test]
async fn key_refused_when_ceiling_lacks_api_key() {
    let Some(w) = world().await else { return };
    let key = w.key("shop", None).await;
    assert_eq!(w.status(&key).await, 200);
    w.methods([true, true, false], [true; 3]).await;
    assert_eq!(w.status(&key).await, 401);
}

#[tokio::test]
async fn key_refused_when_choice_lacks_api_key() {
    let Some(w) = world().await else { return };
    let key = w.key("shop", None).await;
    w.methods([true; 3], [true, true, false]).await;
    assert_eq!(w.status(&key).await, 401);
}

#[tokio::test]
async fn oauth_still_works_with_keys_off() {
    let Some(w) = world().await else { return };
    let key = w.key("shop", None).await;
    let token = w.oauth_token().await;
    // A new tenant's defaults: OAuth and external JWT on, keys off.
    w.methods([true, true, false], [true, true, false]).await;
    assert_eq!(w.status(&key).await, 401);
    assert_eq!(w.status(&token).await, 200);
    let (is_error, text) = w.call(&token, "list_orders").await;
    assert!(!is_error, "{text}");
}

#[tokio::test]
async fn external_jwt_obeys_its_own_switch() {
    let Some(w) = world().await else { return };
    let token = w.oauth_token().await;
    assert_eq!(w.status(&w.external_jwt()).await, 200);
    w.methods([true; 3], [true, false, true]).await;
    assert_eq!(w.status(&w.external_jwt()).await, 401);
    assert_eq!(w.status(&token).await, 200, "OAuth has its own switch");
    w.methods([true, false, true], [true; 3]).await;
    assert_eq!(w.status(&w.external_jwt()).await, 401);
    w.methods([true; 3], [true; 3]).await;
    assert_eq!(w.status(&w.external_jwt()).await, 200);
    // And OAuth off leaves external JWTs alone.
    w.methods([false, true, true], [true; 3]).await;
    assert_eq!(w.status(&token).await, 401);
    assert_eq!(w.status(&w.external_jwt()).await, 200);
}

#[tokio::test]
async fn lowering_ceiling_stops_keys_raising_restores() {
    let Some(w) = world().await else { return };
    let user = w.user(None).await;
    let owned = w.key("shop", Some(KeyOwner::User(user.id))).await;
    let ownerless = w.key("shop", None).await;
    for k in [&owned, &ownerless] {
        assert_eq!(w.status(k).await, 200);
    }
    w.methods([true, true, false], [true; 3]).await;
    for k in [&owned, &ownerless] {
        assert_eq!(w.status(k).await, 401);
    }
    w.methods([true; 3], [true; 3]).await;
    for k in [&owned, &ownerless] {
        assert_eq!(w.status(k).await, 200);
    }
}

#[tokio::test]
async fn refusal_is_same_401_as_wrong_secret() {
    let Some(w) = world().await else { return };
    let key = w.key("shop", None).await;
    let token = w.oauth_token().await;
    w.methods([false, true, false], [true; 3]).await;
    let wrong = w.init("mcpf_not-a-real-key").await;
    assert_eq!(wrong.0, 401);
    for refused in [w.init(&key).await, w.init(&token).await] {
        assert_eq!(refused.0, wrong.0);
        assert_eq!(refused.2, wrong.2);
        let strip = |h: &reqwest::header::HeaderMap| {
            let mut v: Vec<_> = h
                .iter()
                .filter(|(n, _)| *n != "date")
                .map(|(n, v)| (n.to_string(), v.to_str().unwrap().to_owned()))
                .collect();
            v.sort();
            v
        };
        assert_eq!(strip(&refused.1), strip(&wrong.1));
    }
}

#[tokio::test]
async fn user_key_outside_users_projects_is_401() {
    let Some(w) = world().await else { return };
    let elsewhere = w.user(Some(vec!["other"])).await;
    let key = w.key("shop", Some(KeyOwner::User(elsewhere.id))).await;
    assert_eq!(w.status(&key).await, 401);
    let here = w.user(Some(vec!["shop"])).await;
    let key = w.key("shop", Some(KeyOwner::User(here.id))).await;
    assert_eq!(w.status(&key).await, 200);
    // Narrowing the user's projects stops the key at once.
    let other = w.project("other").await;
    w.ts()
        .update_user(
            here.id,
            &forge_store::TenantUserPatch {
                display_name: None,
                projects: Some(Some(vec![other])),
            },
        )
        .await
        .unwrap();
    assert_eq!(w.status(&key).await, 401);
}

#[tokio::test]
async fn removed_user_key_is_401() {
    let Some(w) = world().await else { return };
    let user = w.user(None).await;
    let key = w.key("shop", Some(KeyOwner::User(user.id))).await;
    assert_eq!(w.status(&key).await, 200);
    w.ts().remove_user(user.id).await.unwrap();
    assert_eq!(w.status(&key).await, 401);
}

#[tokio::test]
async fn user_key_assertion_carries_user_sub_and_login() {
    let Some(w) = world().await else { return };
    let user = w.user(None).await;
    let key = w.key("shop", Some(KeyOwner::User(user.id))).await;
    let (is_error, text) = w.call(&key, "list_orders").await;
    assert!(!is_error, "{text}");
    let a = w.last_assertion().await;
    assert_eq!(a["sub"], format!("user|{}", user.id));
    assert_eq!(a["login"], user.login.as_str());
    assert!(a.get("email").is_none(), "{a}");
    assert_eq!(a["tenant"], w.t.as_str());
    assert_eq!(a["project"], "shop");

    // An admin's own key carries that admin's identity.
    let ident =
        w.h.state
            .store
            .operator()
            .upsert_identity("https://idp.test", "idp|ann", Some("ann@acme.test"), None)
            .await
            .unwrap();
    let ann = w
        .ts()
        .put_identity_member(&ident, MemberRole::Admin, "test")
        .await
        .unwrap();
    let key = w.key("shop", Some(KeyOwner::Member(ann.id))).await;
    let (is_error, text) = w.call(&key, "list_orders").await;
    assert!(!is_error, "{text}");
    let a = w.last_assertion().await;
    assert_eq!(a["sub"], "https://idp.test|idp|ann");
    assert_eq!(a["email"], "ann@acme.test");
    assert!(a.get("login").is_none(), "{a}");
}

#[tokio::test]
async fn user_key_refused_by_token_exchange_tool_with_clear_error() {
    let Some(w) = world().await else { return };
    let user = w.user(None).await;
    let key = w.key("shop", Some(KeyOwner::User(user.id))).await;
    let (is_error, text) = w.call(&key, "exchange_orders").await;
    assert!(is_error);
    assert!(
        text.contains(
            "tool `exchange_orders` needs a person who signs in; a user's access key can't use it"
        ),
        "{text}"
    );
    assert!(w.up.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn ownerless_key_works_as_before() {
    let Some(w) = world().await else { return };
    let key = w.key("shop", None).await;
    let c = w.h.connect(&w.t, "shop", &key).await;
    let mut names: Vec<_> = c
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    c.cancel().await.unwrap();
    names.sort();
    assert_eq!(names, ["exchange_orders", "list_orders"]);
    // No person behind it: tools that name one refuse, as before.
    let (is_error, text) = w.call(&key, "list_orders").await;
    assert!(is_error);
    assert!(
        text.contains(
            "tool `list_orders` needs a signed-in person: connect with OAuth sign-in, not an access key"
        ),
        "{text}"
    );
    // A key for another project still doesn't open this one.
    let other = w.key("other", None).await;
    assert_eq!(w.status(&other).await, 401);
}
