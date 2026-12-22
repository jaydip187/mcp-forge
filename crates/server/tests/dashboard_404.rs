use std::sync::Arc;

use forge_exec_http::MapSecretResolver;
use forge_store::Store;
use mcp_forge::{AppState, Security};
use reqwest::Client;
use tokio::net::TcpListener;

#[tokio::test]
async fn html_navigation_only() {
    let store = Store::open_in_memory().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(mcp_forge::serve(
        listener,
        AppState::new(store, Arc::new(MapSecretResolver::default())).with_security(Security {
            require_login: false,
            ..Security::default()
        }),
        std::future::pending(),
    ));
    let client = Client::new();
    let get = |path: &str| {
        client
            .get(format!("{base}{path}"))
            .header("accept", "text/html")
    };
    let html = get("/gone/deep").send().await.unwrap();
    assert_eq!(html.status(), 404);
    assert!(html.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert_eq!(html.headers()["x-content-type-options"], "nosniff");
    assert!(html.headers().contains_key("content-security-policy"));
    let body = html.text().await.unwrap();
    assert!(body.contains("forge-not-found"));
    assert!(body.contains("src=\"/assets/"));
    assert!(!body.contains("forge-mode"));
    let head = client
        .head(format!("{base}/gone"))
        .header("accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), 404);
    assert!(head.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert!(head.bytes().await.unwrap().is_empty());

    let api = get("/api/no-such-endpoint").send().await.unwrap();
    assert_eq!(api.status(), 404);
    assert_eq!(api.headers()["content-type"], "application/json");
    let api_body = api.text().await.unwrap();
    assert!(!api_body.contains("forge-not-found"));

    for path in [
        "/assets/gone.js",
        "/mcp/unknown/extra",
        "/oauth/gone",
        "/.well-known/gone",
        "/t/acme/gone",
    ] {
        let r = get(path).send().await.unwrap();
        assert_eq!(r.status(), 404, "{path}");
        assert_eq!(
            r.headers()["content-type"],
            "text/plain; charset=utf-8",
            "{path}"
        );
        assert_eq!(r.text().await.unwrap(), "not found");
    }
    for request in [
        client.get(format!("{base}/gone")),
        client
            .get(format!("{base}/gone"))
            .header("accept", "text/html;q=0, */*"),
        get("/gone").header("sec-fetch-mode", "cors"),
        client
            .post(format!("{base}/gone"))
            .header("accept", "text/html"),
    ] {
        let r = request.send().await.unwrap();
        assert_eq!(r.status(), 404);
        assert_eq!(r.text().await.unwrap(), "not found");
    }
}
