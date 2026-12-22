mod hosted_common;

use std::io::Write;
use std::net::{SocketAddr, TcpListener};
use std::process::{Command, Stdio};
use std::time::Duration;

use forge_store::{pg_test, OPERATOR_SCOPES};
use hosted_common::{Hosted, BASE, BOOT};
use mcp_forge::login::{hash_password, token_hash};
use reqwest::{Method, RequestBuilder, Response};
use serde_json::{json, Value};

const DB: &str = env!("CARGO_CRATE_NAME");
const ORIGIN: &str = "https://mcp.test";
const PASS: &str = "dashboard passphrase";
const LOGIN: &str = "/operator/auth/login";
const SESSION: &str = "/operator/auth/session";
const LOGOUT: &str = "/operator/auth/logout";
const INFO: &str = "/operator/v1/tenants/demo/api/info";

fn request(addr: SocketAddr, method: Method, path: &str) -> RequestBuilder {
    reqwest::Client::new()
        .request(method, format!("http://{addr}{path}"))
        .header("host", BASE)
}

fn credentials(addr: SocketAddr, name: &str, password: &str) -> RequestBuilder {
    request(addr, Method::POST, LOGIN).json(&json!({"username": name, "password": password}))
}

fn mutation(req: RequestBuilder) -> RequestBuilder {
    req.header("origin", ORIGIN).header("x-mcp-forge", "1")
}

async fn status(req: RequestBuilder) -> u16 {
    req.send().await.unwrap().status().as_u16()
}

fn cookie(response: &Response) -> String {
    let set = response.headers()["set-cookie"].to_str().unwrap();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict"));
    assert!(set.contains("; Secure") && !set.to_lowercase().contains("domain="));
    let pair = set.split(';').next().unwrap();
    assert!(pair.split_once('=').unwrap().0.ends_with("443"));
    pair.to_string()
}

#[tokio::test]
async fn dashboard_auth() {
    let Some(h) = Hosted::start(DB, false).await else {
        return;
    };
    let store = h.state.store.operator();
    let pool = pg_test::operator_pool(&h.state.store);
    let phc = hash_password(PASS);
    let scopes = OPERATOR_SCOPES
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    let account = store.create_operator("Casey", &phc, &scopes).await.unwrap();
    store
        .create_operator("Reader", &phc, &["tenants:read".into()])
        .await
        .unwrap();
    let login = || credentials(h.addr, "casey", PASS);
    let response = mutation(login()).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let pair = cookie(&response);
    let expected =
        json!({"name":"Casey", "account_id":account.id, "scopes":scopes, "home_tenant":null});
    assert_eq!(response.json::<Value>().await.unwrap(), expected);
    let hash = token_hash(pair.split_once('=').unwrap().1);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM operator_sessions WHERE session_hash=$1)"
    )
    .bind(&hash)
    .fetch_one(pool)
    .await
    .unwrap());

    let get = |path| request(h.addr, Method::GET, path).header("cookie", &pair);
    let post = |path| request(h.addr, Method::POST, path).header("cookie", &pair);
    let session = get(SESSION).send().await.unwrap();
    assert_eq!(session.status(), 200);
    assert_eq!(session.json::<Value>().await.unwrap(), expected);
    assert_eq!(
        status(get(SESSION).header("origin", "https://evil.test")).await,
        403
    );
    assert_eq!(
        status(get(SESSION).header("sec-fetch-site", "same-site")).await,
        403
    );
    // The Approvals refresh doesn't keep an idle account signed in.
    let minutes_idle = || async {
        sqlx::query_scalar::<_, f64>(
            "SELECT (extract(epoch FROM now() - last_seen_at) / 60)::float8 \
             FROM operator_sessions WHERE session_hash = $1",
        )
        .bind(&hash)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    sqlx::query("UPDATE operator_sessions SET last_seen_at = now() - interval '1 hour' WHERE session_hash = $1")
        .bind(&hash)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(status(get("/operator/v1/approvals")).await, 200);
    assert!(minutes_idle().await > 59.0);
    assert_eq!(status(get("/operator/v1/whoami")).await, 200);
    assert!(minutes_idle().await < 1.0);
    assert_eq!(status(mutation(login().bearer_auth(BOOT))).await, 401);
    assert_eq!(status(get(SESSION).bearer_auth(BOOT)).await, 401);
    assert_eq!(status(mutation(post(LOGOUT).bearer_auth("bad"))).await, 401);
    assert_eq!(status(login().header("origin", ORIGIN)).await, 403);
    assert_eq!(status(login().header("x-mcp-forge", "1")).await, 403);
    assert_eq!(
        status(
            login()
                .header("x-mcp-forge", "1")
                .header("origin", "https://demo.mcp.test")
        )
        .await,
        403
    );
    assert_eq!(status(post(LOGOUT).header("origin", ORIGIN)).await, 403);
    assert_eq!(
        status(
            post(LOGOUT)
                .header("x-mcp-forge", "1")
                .header("origin", "https://evil.test")
        )
        .await,
        403
    );
    let tenant = "demo.mcp.test";
    assert_eq!(
        status(
            h.http(tenant)
                .get(h.url(tenant, SESSION))
                .header("cookie", &pair)
        )
        .await,
        403
    );
    assert_eq!(
        status(get("/operator/v1/whoami").bearer_auth("invalid")).await,
        401
    );
    let created =
        mutation(post("/operator/v1/tenants")).json(&json!({"slug":"demo","name":"Demo"}));
    assert_eq!(status(created).await, 201);
    assert_eq!(
        status(get(INFO).header("authorization", "Basic invalid")).await,
        401
    );
    assert_eq!(
        status(get(INFO).header("origin", "https://demo.mcp.test")).await,
        403
    );
    let info: Value = get(INFO).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        info["operator"],
        json!({"account_id":account.id,"name":"Casey"})
    );
    let project =
        || post("/operator/v1/tenants/demo/api/projects").json(&json!({"name":"Example"}));
    assert_eq!(status(project().header("origin", ORIGIN)).await, 403);
    assert_eq!(
        status(
            project()
                .header("origin", "https://demo.mcp.test")
                .header("x-mcp-forge", "1")
        )
        .await,
        403
    );
    assert_eq!(status(mutation(project())).await, 201);
    let rows = h.ok(Method::GET, "/audit?tenant=demo", Value::Null).await;
    assert_eq!(rows.as_array().unwrap().len(), 2);
    for row in rows.as_array().unwrap() {
        assert_eq!(row["details"], json!({"account_id":account.id}));
    }
    let reader = mutation(credentials(h.addr, "Reader", PASS))
        .send()
        .await
        .unwrap();
    let read = |path| {
        mutation(request(h.addr, Method::POST, path).header("cookie", cookie(&reader)))
            .json(&json!({"name":"Blocked", "slug":"blocked"}))
    };
    assert_eq!(status(read("/operator/v1/tenants")).await, 403);
    assert_eq!(
        status(read("/operator/v1/tenants/demo/api/projects")).await,
        403
    );
    let automation = h
        .ok(
            Method::POST,
            "/tokens",
            json!({"name":"Bot","scopes":["tenants:read"]}),
        )
        .await;
    let who = get("/operator/v1/whoami")
        .bearer_auth(automation["token"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(who.status(), 200);
    assert!(!who.headers().contains_key("set-cookie"));
    let who: Value = who.json().await.unwrap();
    assert_eq!(who["token_id"], automation["id"]);
    assert!(who.get("account_id").is_none());

    let logout = mutation(post(LOGOUT)).send().await.unwrap();
    assert_eq!(logout.status(), 204);
    assert!(logout.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));
    assert_eq!(status(get(SESSION)).await, 401);

    let fresh = || async { cookie(&mutation(login()).send().await.unwrap()) };
    let check = |c| request(h.addr, Method::GET, SESSION).header("cookie", c);
    for column in ["created_at", "last_seen_at"] {
        let c = fresh().await;
        assert!(c != pair);
        let days = if column == "created_at" { 31 } else { 8 };
        sqlx::query(&format!("UPDATE operator_sessions SET {column}=now()-interval '{days} days' WHERE operator_id=$1"))
            .bind(account.id.to_string()).execute(pool).await.unwrap();
        assert_eq!(status(check(c)).await, 401);
    }
    let before_reset = fresh().await;
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mcp-forge"))
        .env("MCP_FORGE_DATA_DIR", dir.path())
        .env(
            "MCP_FORGE_DATABASE_URL",
            pg_test::url_for(DB, "forge_app").unwrap(),
        )
        .env(
            "MCP_FORGE_OPERATOR_DATABASE_URL",
            pg_test::url_for(DB, "forge_operator").unwrap(),
        )
        .args(["operator", "passwd", "CASEY", "--password-stdin"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(cmd.stdin.take().unwrap(), "{PASS}").unwrap();
    assert!(cmd.wait().unwrap().success());
    assert_eq!(status(check(before_reset)).await, 401);
    // A request that had verified the old hash before the reset may
    // still be waiting to insert a session. It must lose the race.
    assert!(store
        .start_operator_session(account.id, &phc, &token_hash("stale"), &[])
        .await
        .unwrap()
        .is_none());
    let before_disable = fresh().await;
    let (_, current) = store.operator_credentials("Casey").await.unwrap().unwrap();
    sqlx::query("UPDATE operator_accounts SET disabled=true WHERE username='Casey'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(status(check(before_disable)).await, 401);
    assert!(store
        .start_operator_session(account.id, &current, &token_hash("disabled"), &[])
        .await
        .unwrap()
        .is_none());
    assert_eq!(status(mutation(login())).await, 401);
}

#[tokio::test]
async fn dashboard_host_and_port() {
    let Some(h) = Hosted::start_args(DB, false, None, |a| a.public_scheme = "http".into()).await
    else {
        return;
    };
    h.state
        .store
        .operator()
        .create_operator("Port", &hash_password(PASS), &["tenants:read".into()])
        .await
        .unwrap();
    let login = || {
        h.http(BASE)
            .post(h.url(BASE, LOGIN))
            .header("x-mcp-forge", "1")
            .json(&json!({"username":"Port","password":PASS}))
    };
    assert_eq!(
        status(login().header("origin", "http://mcp.test")).await,
        403
    );
    let resp = login()
        .header("origin", h.url(BASE, ""))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let set = resp.headers()["set-cookie"].to_str().unwrap();
    assert!(!set.contains("Secure"));
    assert!(set
        .split_once('=')
        .unwrap()
        .0
        .ends_with(&h.addr.port().to_string()));
    let pair = set.split(';').next().unwrap();
    assert_eq!(
        status(
            h.http(BASE)
                .get(h.url(BASE, SESSION))
                .header("cookie", pair)
        )
        .await,
        200
    );
    let mut state = h.state.clone();
    std::sync::Arc::make_mut(&mut state.cfg).console = false;
    let h = h.restart_with(state).await;
    assert_eq!(status(request(h.addr, Method::GET, SESSION)).await, 404);
    assert_eq!(
        status(request(h.addr, Method::GET, "/operator/v1/whoami").bearer_auth(BOOT)).await,
        200
    );
}

#[tokio::test]
async fn persisted_throttling() {
    let Some(h) = Hosted::start(DB, false).await else {
        return;
    };
    h.state
        .store
        .operator()
        .create_operator("Locked", &hash_password(PASS), &["tenants:read".into()])
        .await
        .unwrap();
    let wrong = |user: &str| {
        mutation(credentials(h.addr, user, "not correct")).header("x-forwarded-for", "192.0.2.1")
    };
    let unknown = wrong("missing").send().await.unwrap();
    assert_eq!(unknown.status(), 401);
    let invalid = unknown.json::<Value>().await.unwrap();
    for _ in 0..5 {
        let resp = wrong("LOCKED").send().await.unwrap();
        assert_eq!(resp.status(), 401);
        assert_eq!(resp.json::<Value>().await.unwrap(), invalid);
    }
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("key");
    std::fs::write(&key, "5e".repeat(32)).unwrap();
    // An independent process and then its replacement see the same lock.
    for _ in 0..2 {
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_mcp-forge"))
            .args([
                "serve",
                "--role",
                "api",
                "--ui",
                "console+portal",
                "--base-domain",
                BASE,
                "--bind",
                &addr.to_string(),
            ])
            .env("MCP_FORGE_KMS", format!("local:{}", key.display()))
            .env(
                "MCP_FORGE_DATABASE_URL",
                pg_test::url_for(DB, "forge_app").unwrap(),
            )
            .env(
                "MCP_FORGE_OPERATOR_DATABASE_URL",
                pg_test::url_for(DB, "forge_operator").unwrap(),
            )
            .env("MCP_FORGE_DATA_DIR", dir.path())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            while tokio::net::TcpStream::connect(addr).await.is_err() {
                assert!(child.try_wait().unwrap().is_none());
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        let locked = mutation(credentials(addr, "Locked", PASS))
            .send()
            .await
            .unwrap();
        assert_eq!(locked.status(), 429);
        assert!(locked.headers().contains_key("retry-after"));
        child.kill().await.unwrap();
    }
    // Continue from six failures at one address, rotating usernames.
    for i in 0..14 {
        assert_eq!(status(wrong(&format!("missing{i}"))).await, 401);
    }
    assert_eq!(status(wrong("different")).await, 429);
    assert_eq!(
        status(mutation(credentials(h.addr, "different", "wrong"))).await,
        401
    );
}
