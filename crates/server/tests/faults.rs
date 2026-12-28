//! Crashes and internal errors of the real server: the caller gets the
//! reference that is in the log, and the server carries on.

use std::sync::{Arc, Mutex};

use forge_core::{SecretCtx, SecretFuture, SecretRef, SecretResolver};
use forge_store::Store;
use mcp_forge::{AppState, Security};
use rmcp::model::CallToolRequestParams;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const MARKER: &str = "marker-51c";

/// A way to crash a tool call without a crash in the server's own code.
struct CrashingSecrets;

impl SecretResolver for CrashingSecrets {
    fn resolve<'a>(&'a self, _: &'a SecretCtx, _: &'a SecretRef) -> SecretFuture<'a> {
        Box::pin(async {
            tokio::task::yield_now().await;
            let value = std::hint::black_box(MARKER);
            panic!("can't read {value}")
        })
    }
}

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }

    /// The crash entry with `reference`.
    fn crash(&self, reference: &str) -> String {
        let text = self.text();
        text.lines()
            .find(|l| l.contains("crashed") && l.contains(reference))
            .unwrap_or_else(|| panic!("no crash {reference} in {text}"))
            .to_owned()
    }
}

/// The 8 characters after "Reference ".
fn reference(text: &str) -> String {
    let (_, rest) = text.split_once("Something went wrong. Reference ").unwrap();
    rest[..8].to_owned()
}

// One test: the crash hook and the log are the whole process's.
#[tokio::test]
async fn a_crash_is_answered_logged_and_survived() {
    let logs = Logs::default();
    let sink = logs.clone();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_env_filter("error,mcp_forge::import=info")
            .with_ansi(false)
            .with_writer(move || sink.clone())
            .finish(),
    )
    .unwrap();
    forge_mcp::fault::install_hook("9.9.9");

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("pong"))
        .mount(&upstream)
        .await;
    let store = Store::open_in_memory().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = AppState::new(store.clone(), Arc::new(CrashingSecrets)).with_security(Security {
        require_login: false,
        ..Security::default()
    });
    tokio::spawn(mcp_forge::serve(listener, state, std::future::pending()));

    let http = reqwest::Client::new();
    let post = |path: String, body: Value| {
        let req = http.post(format!("{base}/api{path}")).json(&body);
        async move { req.send().await.unwrap() }
    };
    let created = |r: reqwest::Response| async move {
        assert!(r.status().is_success(), "{}", r.status());
        r.json::<Value>().await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let p = created(post("/projects".into(), json!({ "name": "Demo" })).await).await;
    let auth = created(
        post(
            format!("/projects/{p}/auth-configs"),
            json!({ "name": "key", "kind": { "type": "bearer" }, "secret_ref": "env:SOME_TOKEN" }),
        )
        .await,
    )
    .await;
    let tool = |name: &str, auth: Value| {
        json!({ "name": name, "enabled": true,
            "kind": { "type": "http", "method": "GET", "base_url": upstream.uri(), "path_template": "/ping", "auth_ref": auth } })
    };
    let boom = created(post(format!("/projects/{p}/tools"), tool("boom", json!(auth))).await).await;
    created(post(format!("/projects/{p}/tools"), tool("ping", Value::Null)).await).await;

    // A web request.
    let r = post(
        format!("/projects/{p}/tools/{boom}/test?note={MARKER}"),
        json!({ "args": {} }),
    )
    .await;
    assert_eq!(r.status(), 500);
    let header = r.headers()["x-error-reference"]
        .to_str()
        .unwrap()
        .to_owned();
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["error"]["reference"], header.as_str());
    assert_eq!(
        reference(body["error"]["message"].as_str().unwrap()),
        header
    );
    let entry = logs.crash(&header);
    for part in ["9.9.9", "faults.rs", "message withheld", "/test"] {
        assert!(entry.contains(part), "{part} missing: {entry}");
    }

    // The next one works, and an ordinary refusal has no reference.
    let r = http.get(format!("{base}/healthz")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let r = http
        .get(format!(
            "{base}/api/projects/{p}/tools/{}",
            uuid::Uuid::nil()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    assert!(!r.headers().contains_key("x-error-reference"));

    // A tool call: the agent gets an answer, and its session goes on.
    let client = ()
        .serve(StreamableHttpClientTransport::from_uri(format!(
            "{base}/mcp/demo"
        )))
        .await
        .unwrap();
    let call = |name: &'static str| {
        let c = &client;
        async move {
            let wait = std::time::Duration::from_secs(20);
            let r = tokio::time::timeout(wait, c.call_tool(CallToolRequestParams::new(name)))
                .await
                .expect("an answer")
                .unwrap();
            (
                r.is_error.unwrap_or(false),
                serde_json::to_string(&r.content).unwrap(),
            )
        }
    };
    let (failed, text) = call("boom").await;
    assert!(failed, "{text}");
    let entry = logs.crash(&reference(&text));
    assert!(entry.contains("mcp.tool=boom"), "{entry}");
    let (failed, text) = call("ping").await;
    assert!(!failed && text.contains("pong"), "{text}");

    // The address of a spec may hold a key.
    let at = upstream
        .uri()
        .replace("http://", &format!("http://ann:{MARKER}@"));
    let spec = json!({ "url": format!("{at}/{MARKER}/openapi.json?api_key={MARKER}") });
    post(format!("/projects/{p}/import/openapi/preview"), spec).await;
    assert!(logs.text().contains("fetching spec"), "{}", logs.text());

    assert!(!logs.text().contains(MARKER), "a value reached the log");
}
