//! Inbound methods (operator ceiling and tenant choice) on the MCP
//! endpoint, and access keys that act for their owner.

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
        format!("{BASE}/t/{}", self.t)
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
                    contact_email: None,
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
                contact_email: None,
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

// ---- key lifetime cap, owners and renew --------------------------------------

use chrono::{DateTime, Duration, Utc};
use hosted_common::browser::Browser;

impl World {
    async fn set_cap(&self, days: Option<u32>) {
        let op = self.h.state.store.operator();
        let mut policy = op.get_tenant(self.tid).await.unwrap().policy;
        policy.inbound.key_max_days = days;
        op.update_tenant(
            self.tid,
            &forge_store::TenantPatch {
                policy: Some(policy),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }

    /// Creates a key on `shop` through the operator API, for a new user
    /// unless the body names an owner.
    async fn create(&self, mut body: Value) -> (u16, Value) {
        if body.get("owner").is_none() {
            body["owner"] = self.h.owner(&self.t).await;
        }
        self.create_raw(body).await
    }

    async fn create_raw(&self, body: Value) -> (u16, Value) {
        self.h
            .api(
                Method::POST,
                &format!("/tenants/{}/projects/shop/keys", self.t),
                hosted_common::BOOT,
                body,
            )
            .await
    }

    async fn renew(&self, id: &str, body: Value) -> (u16, Value) {
        self.h
            .api(
                Method::POST,
                &format!("/tenants/{}/projects/shop/keys/{id}/renew", self.t),
                hosted_common::BOOT,
                body,
            )
            .await
    }

    fn portal(&self, path: &str) -> String {
        format!("https://{BASE}/t/{}/portal/api{path}", self.t)
    }

    /// A browser signed in as a tenant administrator: browser, CSRF, member id.
    async fn portal_admin(&self) -> (Browser, String, String) {
        let subject = uniq("sub");
        let email = format!("{subject}@acme.test");
        let link = self
            .h
            .ok(
                Method::POST,
                &format!("/tenants/{}/embed-sessions", self.t),
                json!({ "subject": subject, "email": email, "role": "admin" }),
            )
            .await;
        let b = Browser::new(&self.h);
        let landed = b.follow(link["url"].as_str().unwrap()).await;
        assert!(landed.status < 400, "{}", landed.body);
        let (s, session) = b
            .api(Method::GET, &self.portal("/session"), None, None)
            .await;
        assert_eq!(s, 200, "{session}");
        let csrf = session["csrf"].as_str().unwrap().to_owned();
        let members = self
            .h
            .ok(
                Method::GET,
                &format!("/tenants/{}/members", self.t),
                Value::Null,
            )
            .await;
        let id = members
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["email"] == json!(email))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        (b, csrf, id)
    }
}

fn at(v: &Value) -> DateTime<Utc> {
    v["expires_at"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn cap_sets_expiry_when_none_given() {
    let Some(w) = world().await else { return };
    w.set_cap(Some(30)).await;
    let (s, k) = w.create(json!({ "name": "capped" })).await;
    assert_eq!(s, 201, "{k}");
    let want = Utc::now() + Duration::days(30);
    assert!((at(&k) - want).num_seconds().abs() < 60, "{k}");
}

#[tokio::test]
async fn expiry_beyond_cap_is_422() {
    let Some(w) = world().await else { return };
    w.set_cap(Some(30)).await;
    let later = Utc::now() + Duration::days(31);
    let (s, v) = w
        .create(json!({ "name": "long", "expires_at": later }))
        .await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("expires_at"), "{v}");
}

#[tokio::test]
async fn earlier_expiry_kept() {
    let Some(w) = world().await else { return };
    w.set_cap(Some(30)).await;
    let earlier = Utc::now() + Duration::days(5);
    let (s, k) = w
        .create(json!({ "name": "short", "expires_at": earlier }))
        .await;
    assert_eq!(s, 201, "{k}");
    assert!((at(&k) - earlier).num_seconds().abs() < 2, "{k}");
}

#[tokio::test]
async fn no_cap_keeps_todays_behaviour() {
    let Some(w) = world().await else { return };
    let (s, k) = w.create(json!({ "name": "forever" })).await;
    assert_eq!(s, 201, "{k}");
    assert!(k["expires_at"].is_null(), "{k}");
    let far = Utc::now() + Duration::days(900);
    let (s, k) = w.create(json!({ "name": "far", "expires_at": far })).await;
    assert_eq!(s, 201, "{k}");
    assert!((at(&k) - far).num_seconds().abs() < 2);
}

#[tokio::test]
async fn portal_key_requires_owner() {
    let Some(w) = world().await else { return };
    let (b, csrf, me) = w.portal_admin().await;
    let url = w.portal("/projects/shop/keys");
    let (s, v) = b
        .api(
            Method::POST,
            &url,
            Some(json!({ "name": "agent" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("owner"), "{v}");
    let user = w.user(None).await;
    let (s, k) = b
        .api(
            Method::POST,
            &url,
            Some(json!({ "name": "agent", "owner": { "user": user.id } })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201, "{k}");
    assert_eq!(k["owner"], json!({ "user": user.id }));
    let (s, k) = b
        .api(
            Method::POST,
            &url,
            Some(json!({ "name": "mine", "owner": { "member": me } })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201, "{k}");
    let (_, list) = b.api(Method::GET, &url, None, None).await;
    let owners: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["owner"].clone())
        .collect();
    assert!(owners.contains(&json!({ "member": me })), "{list}");
    assert!(owners.contains(&json!({ "user": user.id })), "{list}");
}

#[tokio::test]
async fn owner_from_other_tenant_is_422() {
    let Some(w) = world().await else { return };
    let other = uniq("t");
    let created =
        w.h.ok(
            Method::POST,
            "/tenants",
            json!({ "slug": other, "name": other }),
        )
        .await;
    let oid = TenantId(created["id"].as_str().unwrap().parse().unwrap());
    let stranger =
        w.h.state
            .store
            .tenant(oid)
            .add_user(
                &NewTenantUser {
                    contact_email: None,
                    login: uniq("eve-"),
                    display_name: "Eve".into(),
                    projects: None,
                },
                "test",
            )
            .await
            .unwrap();
    let (s, v) = w
        .create(json!({ "name": "x", "owner": { "user": stranger.id } }))
        .await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("owner"), "{v}");
    let (s, v) = w
        .create(json!({ "name": "y", "owner": { "member": Uuid::new_v4() } }))
        .await;
    assert_eq!(s, 422, "{v}");
}

#[tokio::test]
async fn owner_without_project_access_is_422() {
    let Some(w) = world().await else { return };
    let elsewhere = w.user(Some(vec!["other"])).await;
    let (s, v) = w
        .create(json!({ "name": "x", "owner": { "user": elsewhere.id } }))
        .await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("owner"), "{v}");
    let here = w.user(Some(vec!["shop"])).await;
    let (s, v) = w
        .create(json!({ "name": "x", "owner": { "user": here.id } }))
        .await;
    assert_eq!(s, 201, "{v}");
    // A member limited to another project can't own a key here either.
    let other = w.project("other").await;
    let m = w
        .ts()
        .add_member(
            &forge_store::NewMember {
                email: Some(format!("{}@acme.test", uniq("m"))),
                subject: None,
                role: MemberRole::Member,
                projects: Some(vec![other]),
            },
            "test",
        )
        .await
        .unwrap();
    let (s, v) = w
        .create(json!({ "name": "z", "owner": { "member": m.id } }))
        .await;
    assert_eq!(s, 422, "{v}");
}

#[tokio::test]
async fn renew_old_key_works_in_grace_then_stops() {
    let Some(w) = world().await else { return };
    let (s, old) = w.create(json!({ "name": "agent" })).await;
    assert_eq!(s, 201, "{old}");
    let old_secret = old["key"].as_str().unwrap().to_owned();
    let (s, new) = w
        .renew(old["id"].as_str().unwrap(), json!({ "grace_secs": 2 }))
        .await;
    assert_eq!(s, 201, "{new}");
    let new_secret = new["key"].as_str().unwrap().to_owned();
    assert_ne!(new_secret, old_secret);
    assert_eq!(new["name"], "agent-r1");
    assert_eq!(w.status(&old_secret).await, 200);
    assert_eq!(w.status(&new_secret).await, 200);
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert_eq!(w.status(&old_secret).await, 401);
    assert_eq!(w.status(&new_secret).await, 200);
}

#[tokio::test]
async fn renew_keeps_owner_and_tools() {
    let Some(w) = world().await else { return };
    let user = w.user(None).await;
    w.set_cap(Some(10)).await;
    let (s, old) = w
        .create(json!({ "name": "x", "tools": ["list_orders"], "owner": { "user": user.id } }))
        .await;
    assert_eq!(s, 201, "{old}");
    let id = old["id"].as_str().unwrap();
    let (s, r1) = w.renew(id, json!({})).await;
    assert_eq!(s, 201, "{r1}");
    assert_eq!(r1["owner"], json!({ "user": user.id }));
    assert_eq!(r1["tools"], json!(["list_orders"]));
    assert_eq!(r1["project_id"], old["project_id"]);
    assert_eq!(r1["name"], "x-r1");
    let want = Utc::now() + Duration::days(10);
    assert!((at(&r1) - want).num_seconds().abs() < 60, "{r1}");
    // The old key now ends within a day (default grace), never later than before.
    let old_now = w
        .ts()
        .list_api_keys(w.project("shop").await)
        .await
        .unwrap()
        .into_iter()
        .find(|k| k.id.to_string() == id)
        .unwrap();
    let left = old_now.expires_at.unwrap() - Utc::now();
    assert!(
        left <= Duration::hours(24) && left > Duration::hours(23),
        "{left}"
    );
    // Renewing again, or the original again, picks the next free suffix.
    let (_, r2) = w.renew(r1["id"].as_str().unwrap(), json!({})).await;
    assert_eq!(r2["name"], "x-r2");
    let (_, r3) = w.renew(id, json!({})).await;
    assert_eq!(r3["name"], "x-r3");
}

#[tokio::test]
async fn renew_keeps_lifetime_of_expiring_key() {
    let Some(w) = world().await else { return };
    let thirty = Utc::now() + Duration::days(30);
    let (s, old) = w
        .create(json!({ "name": "month", "expires_at": thirty }))
        .await;
    assert_eq!(s, 201, "{old}");
    let (s, month) = w.renew(old["id"].as_str().unwrap(), json!({})).await;
    assert_eq!(s, 201, "{month}");
    assert!(!month["expires_at"].is_null(), "{month}");
    let want = Utc::now() + Duration::days(30);
    assert!((at(&month) - want).num_seconds().abs() < 60, "{month}");

    // A key without expiry renews to one without expiry.
    let (_, forever) = w.create(json!({ "name": "forever" })).await;
    let (s, new) = w.renew(forever["id"].as_str().unwrap(), json!({})).await;
    assert_eq!(s, 201, "{new}");
    assert!(new["expires_at"].is_null(), "{new}");

    // A cap shorter than the old lifetime still bounds the new key.
    w.set_cap(Some(10)).await;
    let (s, new) = w.renew(month["id"].as_str().unwrap(), json!({})).await;
    assert_eq!(s, 201, "{new}");
    let want = Utc::now() + Duration::days(10);
    assert!((at(&new) - want).num_seconds().abs() < 60, "{new}");
}

#[tokio::test]
async fn read_only_token_lists_keys() {
    let Some(w) = world().await else { return };
    let (s, _) = w.create(json!({ "name": "listed" })).await;
    assert_eq!(s, 201);
    let t =
        w.h.ok(
            Method::POST,
            "/tokens",
            json!({ "name": uniq("ro-"), "scopes": ["tenants:read"] }),
        )
        .await;
    let token = t["token"].as_str().unwrap();
    let (s, v) =
        w.h.api(
            Method::GET,
            &format!("/tenants/{}/projects/shop/keys", w.t),
            token,
            Value::Null,
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert!(
        v.as_array().unwrap().iter().any(|k| k["name"] == "listed"),
        "{v}"
    );
    assert!(
        v.as_array().unwrap().iter().all(|k| k.get("key").is_none()),
        "{v}"
    );
}

#[tokio::test]
async fn expiry_just_past_cap_is_allowed_for_clock_skew() {
    let Some(w) = world().await else { return };
    w.set_cap(Some(30)).await;
    let skewed = Utc::now() + Duration::days(30) + Duration::minutes(2);
    let (s, k) = w
        .create(json!({ "name": "skewed", "expires_at": skewed }))
        .await;
    assert_eq!(s, 201, "{k}");
    let late = Utc::now() + Duration::days(30) + Duration::minutes(10);
    let (s, v) = w
        .create(json!({ "name": "late", "expires_at": late }))
        .await;
    assert_eq!(s, 422, "{v}");
}

#[tokio::test]
async fn refused_key_keeps_last_used_at() {
    let Some(w) = world().await else { return };
    let user = w.user(None).await;
    let key = w.key("shop", Some(KeyOwner::User(user.id))).await;
    let pid = w.project("shop").await;
    let last_used = || async { w.ts().list_api_keys(pid).await.unwrap()[0].last_used_at };
    // Keys off: refused, and not marked as used.
    w.methods([true; 3], [true, true, false]).await;
    assert_eq!(w.status(&key).await, 401);
    assert_eq!(last_used().await, None);
    // Back on, but the owner may no longer reach the project.
    w.methods([true; 3], [true; 3]).await;
    let other = w.project("other").await;
    w.ts()
        .update_user(
            user.id,
            &forge_store::TenantUserPatch {
                contact_email: None,
                display_name: None,
                projects: Some(Some(vec![other])),
            },
        )
        .await
        .unwrap();
    assert_eq!(w.status(&key).await, 401);
    assert_eq!(last_used().await, None);
    // Accepted: now it is.
    w.ts()
        .update_user(
            user.id,
            &forge_store::TenantUserPatch {
                contact_email: None,
                display_name: None,
                projects: Some(None),
            },
        )
        .await
        .unwrap();
    assert_eq!(w.status(&key).await, 200);
    assert!(last_used().await.is_some());
}

#[tokio::test]
async fn renew_grace_above_max_is_422() {
    let Some(w) = world().await else { return };
    let (_, old) = w.create(json!({ "name": "agent" })).await;
    let id = old["id"].as_str().unwrap();
    let (s, v) = w.renew(id, json!({ "grace_secs": 604_801 })).await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("grace_secs"), "{v}");
    let (s, v) = w.renew(id, json!({ "grace_secs": 604_800 })).await;
    assert_eq!(s, 201, "{v}");
}

#[tokio::test]
async fn tenant_admin_cannot_renew() {
    let Some(w) = world().await else { return };
    let (_, old) = w.create(json!({ "name": "agent" })).await;
    let id = old["id"].as_str().unwrap();
    let (b, csrf, _) = w.portal_admin().await;
    // No portal route renews.
    let (s, _) = b
        .api(
            Method::POST,
            &w.portal(&format!("/projects/shop/keys/{id}/renew")),
            Some(json!({})),
            Some(&csrf),
        )
        .await;
    assert!(s == 404 || s == 405, "{s}");
    // And the operator route wants an operator token.
    let (s, _) =
        w.h.api(
            Method::POST,
            &format!("/tenants/{}/projects/shop/keys/{id}/renew", w.t),
            "not-a-token",
            json!({}),
        )
        .await;
    assert_eq!(s, 401);
}

#[tokio::test]
async fn operator_key_requires_owner() {
    let Some(w) = world().await else { return };
    let (s, v) = w.create_raw(json!({ "name": "agent" })).await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("owner"), "{v}");
    let (s, v) = w
        .create_raw(json!({ "name": "agent", "owner": w.h.owner(&w.t).await }))
        .await;
    assert_eq!(s, 201, "{v}");
}

#[tokio::test]
async fn renew_of_ownerless_key_is_422() {
    let Some(w) = world().await else { return };
    let (key, _) = w
        .ts()
        .create_api_key(
            w.project("shop").await,
            &ApiKeyInput {
                name: "legacy".into(),
                tools: None,
                expires_at: None,
            },
            Some("test"),
            None,
        )
        .await
        .unwrap();
    let (s, v) = w.renew(&key.id.to_string(), json!({})).await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("owner"), "{v}");
    assert!(v.to_string().contains("recreate"), "{v}");
    // Still listed and revocable.
    let (s, _) =
        w.h.api(
            Method::DELETE,
            &format!("/tenants/{}/keys/{}", w.t, key.id),
            hosted_common::BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 204);
}

#[tokio::test]
async fn admin_cannot_create_key_for_another_member() {
    let Some(w) = world().await else { return };
    let (b, csrf, me) = w.portal_admin().await;
    let (_, _, other) = w.portal_admin().await;
    let url = w.portal("/projects/shop/keys");
    let (s, v) = b
        .api(
            Method::POST,
            &url,
            Some(json!({ "name": "theirs", "owner": { "member": other } })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("owner"), "{v}");
    let (s, v) = b
        .api(
            Method::POST,
            &url,
            Some(json!({ "name": "mine", "owner": { "member": me } })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    // The operator may still name any member.
    let (s, v) = w
        .create(json!({ "name": "by-operator", "owner": { "member": other } }))
        .await;
    assert_eq!(s, 201, "{v}");
}

// ---- portal: method choice, connect and verify guidance ----------------------

impl World {
    /// The tenant's admin audit log, as text.
    async fn audit_log(&self) -> String {
        self.h
            .ok(
                Method::GET,
                &format!("/audit?tenant={}", self.t),
                Value::Null,
            )
            .await
            .to_string()
    }
}

fn field_names(v: &Value) -> Vec<String> {
    v["error"]["fields"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|f| f["field"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn choice_beyond_ceiling_is_422() {
    let Some(w) = world().await else { return };
    w.methods([true, true, false], [true, true, false]).await;
    let (b, csrf, _) = w.portal_admin().await;
    let url = w.portal("/inbound");
    let (s, v) = b.api(Method::GET, &url, None, None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v["ceiling"],
        json!({ "oauth": true, "external_jwt": true, "api_key": false, "key_max_days": null })
    );
    assert_eq!(
        v["choice"],
        json!({ "oauth": true, "external_jwt": true, "api_key": false })
    );
    assert_eq!(v["external_jwt_available"], true);

    // Writes need the CSRF token.
    let (s, _) = b
        .api(Method::PATCH, &url, Some(json!({ "oauth": false })), None)
        .await;
    assert_eq!(s, 403);
    let (s, v) = b
        .api(
            Method::PATCH,
            &url,
            Some(json!({ "api_key": true })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert_eq!(field_names(&v), ["api_key"], "{v}");
    assert!(!w.ts().inbound_choice().await.unwrap().api_key);

    // A partial choice changes only what it names, and is audited.
    let (s, v) = b
        .api(
            Method::PATCH,
            &url,
            Some(json!({ "oauth": false })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v["choice"],
        json!({ "oauth": false, "external_jwt": true, "api_key": false })
    );
    assert!(!w.ts().inbound_choice().await.unwrap().oauth);
    let log = w.audit_log().await;
    assert!(log.contains("tenant.inbound_changed"), "{log}");
    assert!(log.contains("before") && log.contains("after"), "{log}");

    // Once the operator allows keys, the admin may turn them on.
    w.methods([true, true, true], [false, true, false]).await;
    let (s, v) = b
        .api(
            Method::PATCH,
            &url,
            Some(json!({ "oauth": true, "external_jwt": true, "api_key": true })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        w.ts().inbound_choice().await.unwrap(),
        InboundChoice::all_on()
    );
    let key = w
        .key("shop", Some(KeyOwner::User(w.user(None).await.id)))
        .await;
    assert_eq!(w.status(&key).await, 200);
}

#[tokio::test]
async fn connect_lists_enabled_methods_without_secrets() {
    let Some(w) = world().await else { return };
    w.methods([true, true, true], [true, false, true]).await;
    let key = w
        .key("shop", Some(KeyOwner::User(w.user(None).await.id)))
        .await;
    let (b, _, _) = w.portal_admin().await;
    let (s, v) = b.api(Method::GET, &w.portal("/connect"), None, None).await;
    assert_eq!(s, 200, "{v}");
    let list = v.as_array().unwrap();
    let shop = list.iter().find(|p| p["project"] == "shop").unwrap();
    assert_eq!(
        shop["endpoint"],
        format!("https://{BASE}/t/{}/mcp/shop", w.t)
    );
    assert_eq!(shop["methods"], json!(["oauth", "api_key"]));
    assert!(list.iter().any(|p| p["project"] == "other"), "{v}");
    let text = v.to_string();
    for secret in [key.as_str(), "svc-secret-1"] {
        assert!(!text.contains(secret), "{text}");
    }
    assert!(
        !text.contains("mcpf_") || text.contains("mcpf_YOUR_KEY"),
        "{text}"
    );

    // Both layers count: the ceiling takes away what the choice leaves on.
    w.methods([false, true, true], [true, true, true]).await;
    let (_, v) = b.api(Method::GET, &w.portal("/connect"), None, None).await;
    let shop = v
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["project"] == "shop")
        .unwrap()
        .clone();
    assert_eq!(shop["methods"], json!(["external_jwt", "api_key"]));
}

#[tokio::test]
async fn verify_lists_only_identity_assertion_tools() {
    let Some(w) = world().await else { return };
    let (b, _, _) = w.portal_admin().await;
    let (s, v) = b
        .api(Method::GET, &w.portal("/projects/shop/verify"), None, None)
        .await;
    assert_eq!(s, 200, "{v}");
    let tools = v.as_array().unwrap();
    assert_eq!(tools.len(), 1, "{v}");
    let t = &tools[0];
    assert_eq!(t["tool"], "list_orders");
    assert_eq!(t["issuer"], format!("https://{BASE}"));
    assert_eq!(
        t["jwks_url"],
        format!("https://{BASE}/.well-known/jwks.json")
    );
    assert_eq!(t["audience"], "https://api.example.com");
    assert_eq!(t["header"], "X-Forge-Identity");
    assert_eq!(t["ttl_secs"], 60);
    let names: Vec<&str> = t["claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    for want in [
        "sub",
        "iss",
        "aud",
        "iat",
        "exp",
        "jti",
        "tenant",
        "tenant_id",
        "project",
        "tool",
        "email",
        "login",
        "sample",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    // Upstreams are told to refuse the portal's sample assertions.
    let sample = t["claims"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "sample")
        .unwrap()["description"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(sample.contains("refuse"), "{sample}");
    assert!(!v.to_string().contains("svc-secret-1"), "{v}");

    let (s, v) = b
        .api(Method::GET, &w.portal("/projects/other/verify"), None, None)
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v, json!([]));

    // The lifetime shown is the one the signer applies (30 to 300 s), even
    // when the stored setting is outside that range.
    for (stored, shown) in [(900, 300), (5, 30)] {
        sqlx::query(
            "UPDATE auth_configs SET kind = (kind::jsonb || jsonb_build_object('ttl_secs', $2::int))::text              WHERE tenant_id = $1 AND name = 'who'",
        )
        .bind(w.tid.0.to_string())
        .bind(stored)
        .execute(forge_store::pg_test::operator_pool(&w.h.state.store))
        .await
        .unwrap();
        let (s, v) = b
            .api(Method::GET, &w.portal("/projects/shop/verify"), None, None)
            .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v[0]["ttl_secs"], shown, "{stored}: {v}");
    }
    let (s, _) = b
        .api(Method::GET, &w.portal("/projects/nope/verify"), None, None)
        .await;
    assert_eq!(s, 404);
}

/// Checks `jwt` against the server's JWKS; returns (JOSE header, claims).
async fn verify_jwt(h: &Hosted, jwt: &str) -> (Value, Value) {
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
    let header: Value = serde_json::from_slice(&B64.decode(hd).unwrap()).unwrap();
    let kid = header["kid"].as_str().unwrap();
    let key = set["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["kid"] == kid)
        .expect("the signing key is published");
    let mut point = vec![4u8];
    point.extend(B64.decode(key["x"].as_str().unwrap()).unwrap());
    point.extend(B64.decode(key["y"].as_str().unwrap()).unwrap());
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, &point)
        .verify(format!("{hd}.{p}").as_bytes(), &B64.decode(s).unwrap())
        .expect("signature verifies");
    (
        header,
        serde_json::from_slice(&B64.decode(p).unwrap()).unwrap(),
    )
}

#[tokio::test]
async fn sample_assertion_verifies_against_jwks_and_is_marked() {
    let Some(w) = world().await else { return };
    let (b, csrf, me) = w.portal_admin().await;
    let url = w.portal("/projects/shop/tools/list_orders/sample-assertion");
    let (s, _) = b.api(Method::POST, &url, None, None).await;
    assert_eq!(s, 403, "CSRF first");
    let (s, v) = b.api(Method::POST, &url, None, Some(&csrf)).await;
    assert_eq!(s, 200, "{v}");
    let token = v["token"].as_str().unwrap();
    let (header, claims) = verify_jwt(&w.h, token).await;
    assert_eq!(v["header"], header);
    assert_eq!(v["claims"], claims);
    assert_eq!(v["http_header"], "X-Forge-Identity");
    assert_eq!(claims["sample"], true);
    assert_eq!(claims["iss"], format!("https://{BASE}"));
    assert_eq!(claims["aud"], "https://api.example.com");
    assert_eq!(claims["tenant"], json!(w.t));
    assert_eq!(claims["tenant_id"], json!(w.tid.0));
    assert_eq!(claims["project"], "shop");
    assert_eq!(claims["tool"], "list_orders");
    let ttl = claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap();
    assert_eq!(ttl, 60);
    // The subject is the calling admin.
    let member = w.ts().get_member(me.parse().unwrap()).await.unwrap();
    let ident =
        w.h.state
            .store
            .operator()
            .get_identity(member.identity_id.unwrap())
            .await
            .unwrap();
    let email = ident.email.clone().or(member.email);
    assert!(email.is_some());
    assert_eq!(claims["email"], json!(email));
    assert_eq!(claims["sub"], format!("{}|{}", ident.issuer, ident.subject));
    assert!(claims.get("login").is_none(), "{claims}");

    // Only for identity-assertion tools.
    let (s, v) = b
        .api(
            Method::POST,
            &w.portal("/projects/shop/tools/exchange_orders/sample-assertion"),
            None,
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    let (s, _) = b
        .api(
            Method::POST,
            &w.portal("/projects/shop/tools/nope/sample-assertion"),
            None,
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 404);

    // Not for a tool that is turned off: 409.
    w.h.ok(
        Method::PATCH,
        &format!("/tenants/{}/projects/shop/tools/list_orders", w.t),
        json!({ "enabled": false }),
    )
    .await;
    let (s, v) = b.api(Method::POST, &url, None, Some(&csrf)).await;
    assert_eq!(s, 409, "{v}");
    assert!(v.get("token").is_none(), "{v}");
}
