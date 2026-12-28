use super::*;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ISS: &str = "https://forge.example.com/t/acme";
const CLAUDE: &str = "https://claude.ai/oauth/mcp-oauth-client-metadata";
const CODE: &str = "https://claude.ai/oauth/claude-code-client-metadata";
const CHATGPT: &str = "https://chatgpt.com/oauth/client.json";

fn parse(id: &str, v: &Value) -> Result<Document, DocError> {
    parse_document(id, v.to_string().as_bytes())
}

fn invalid<T>(r: Result<T, DocError>) -> bool {
    matches!(r, Err(DocError::Invalid(_)))
}

#[test]
fn address_rules() {
    for ok in [
        CLAUDE,
        "https://app.test:8443/client.json",
        "https://app.test/a?v=1",
        "https://app.test/a..b/.well-known",
    ] {
        assert!(check_address(ok, ISS, false).is_ok(), "{ok}");
    }
    let long = format!("https://app.test/{}", "a".repeat(2000));
    for bad in [
        "http://app.test/client.json",
        "HTTPS://app.test/client.json",
        "https://app.test",
        "https://app.test/",
        "https://app.test/?a=/b",
        "https://me@app.test/c",
        "https://me:pw@app.test/c",
        "https://@app.test/c",
        "https://app.test/c#x",
        "https://app.test/c#",
        "https://app.test/a/../c",
        "https://app.test/./c",
        "https://app.test/a/%2e%2E/c",
        "https://app.test/a/.%2e",
        "https://app.test\\c",
        "https://app.test/a\tb",
        "https://app.test/a b",
        "https:///app.test/c",
        "https://forge.example.com/t/other/client.json",
        "https://forge.example.com:443/c",
        &long,
    ] {
        assert!(invalid(check_address(bad, ISS, false)), "{bad}");
    }
}

/// As the three apps published them on 2026-12-28.
#[test]
fn the_published_documents_are_accepted() {
    let claude = json!({"client_id":CLAUDE,"client_name":"Claude","client_uri":"https://claude.ai",
        "redirect_uris":["https://claude.ai/api/mcp/auth_callback"],
        "grant_types":["authorization_code","refresh_token","urn:ietf:params:oauth:grant-type:jwt-bearer"],
        "response_types":["code"],"token_endpoint_auth_method":"none"});
    let code = json!({"client_id":CODE,"client_name":"Claude Code","client_uri":"https://claude.ai",
        "redirect_uris":["http://localhost/callback","http://127.0.0.1/callback"],
        "grant_types":["authorization_code","refresh_token"],"response_types":["code"],
        "application_type":"native","token_endpoint_auth_method":"none"});
    let chatgpt = json!({"client_id":CHATGPT,"client_uri":"https://chatgpt.com/",
        "client_ip_ranges_uri":"https://openai.com/chatgpt-connectors-oauth.json",
        "redirect_uris":["https://chatgpt.com/connector_platform_oauth_redirect"],"client_name":"ChatGPT",
        "logo_uri":"https://persistent.oaistatic.com/sonic/misc/openai-logo.png",
        "token_endpoint_auth_method":"private_key_jwt",
        "token_endpoint_auth_methods_supported":["none","private_key_jwt"],
        "grant_types":["authorization_code","refresh_token","urn:ietf:params:oauth:grant-type:jwt-bearer"],
        "response_types":["code"],"token_endpoint_auth_signing_alg":"RS256",
        "jwks_uri":"https://chatgpt.com/oauth/jwks.json"});
    for (id, doc, name, uris) in [
        (CLAUDE, claude, "Claude", 1),
        (CODE, code, "Claude Code", 2),
        (CHATGPT, chatgpt, "ChatGPT", 1),
    ] {
        let d = parse(id, &doc).unwrap();
        assert_eq!((d.name.as_str(), d.redirect_uris.len()), (name, uris));
    }
}

#[test]
fn document_rules() {
    let id = "https://app.test/client.json";
    let with = |k: &str, v: Value| {
        let mut d = json!({ "client_id": id, "client_name": "App", "redirect_uris": ["https://app.test/cb"] });
        d[k] = v;
        parse(id, &d)
    };
    let many: Vec<String> = (0..11).map(|i| format!("https://app.test/{i}")).collect();
    let long = format!("https://app.test/{}", "a".repeat(2000));
    for (k, v) in [
        ("client_id", json!("https://app.test:443/client.json")),
        ("client_id", Value::Null),
        ("client_secret", json!("x")),
        ("client_secret_expires_at", json!(0)),
        ("token_endpoint_auth_method", json!("client_secret_basic")),
        ("token_endpoint_auth_method", json!("private_key_jwt")),
        (
            "token_endpoint_auth_methods_supported",
            json!(["private_key_jwt"]),
        ),
        (
            "token_endpoint_auth_methods_supported",
            json!(["none", "client_secret_post"]),
        ),
        ("token_endpoint_auth_methods_supported", json!([])),
        ("redirect_uris", json!([])),
        ("redirect_uris", json!(many)),
        ("redirect_uris", json!([long])),
        (
            "redirect_uris",
            json!(["https://app.test/cb", "http://evil.example/cb"]),
        ),
        ("redirect_uris", json!("https://app.test/cb")),
        ("grant_types", json!(["refresh_token"])),
        ("response_types", json!(["token"])),
    ] {
        assert!(invalid(with(k, v.clone())), "{k}: {v}");
    }
    assert!(invalid(parse_document(id, b"<html>")));
    assert!(invalid(parse_document(id, b"[]")));
    // Only a name is missing: the site's host stands in.
    for v in [Value::Null, json!("  ")] {
        assert_eq!(with("client_name", v).unwrap().name, "app.test");
    }
    let name = with("client_name", json!("é".repeat(300))).unwrap().name;
    assert_eq!(name.chars().count(), 100);
}

#[test]
fn keep_for_is_clamped() {
    for (header, minutes) in [
        (None, 60),
        (Some("public"), 60),
        (Some("public, max-age=600"), 10),
        (Some("Max-Age=\"600\""), 10),
        (Some("max-age=0"), 5),
        (Some("no-store"), 5),
        (Some("no-cache, max-age=9000"), 5),
        (Some("max-age=99999999999"), 24 * 60),
        (Some("max-age=x"), 60),
        (Some("s-maxage=600"), 60),
    ] {
        assert_eq!(keep_for(header).num_minutes(), minutes, "{header:?}");
    }
}

// ---- fetching ----------------------------------------------------------------

async fn serving(r: ResponseTemplate) -> (MockServer, String) {
    let m = MockServer::start().await;
    let id = format!("{}/client.json", m.uri());
    Mock::given(method("GET"))
        .and(path("/client.json"))
        .and(header("accept", "application/json"))
        .respond_with(r)
        .mount(&m)
        .await;
    (m, id)
}

/// A valid document for `id`, padded to `size` bytes.
fn doc(id: &str, size: usize) -> String {
    let mut s = json!({ "client_id": id, "redirect_uris": ["https://app.test/cb"] }).to_string();
    while s.len() < size {
        s.push(' ');
    }
    s
}

#[tokio::test]
async fn fetches_a_document() {
    let m = MockServer::start().await;
    let id = format!("{}/client.json", m.uri());
    Mock::given(path("/client.json"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("cache-control", "max-age=600")
                .set_body_string(doc(&id, 5120)),
        )
        .mount(&m)
        .await;
    let (d, keep) = ClientDocs::for_tests().fetch(&id, ISS).await.unwrap();
    assert_eq!(d.redirect_uris, ["https://app.test/cb"]);
    assert_eq!(keep.num_seconds(), 600);
    let sent = &m.received_requests().await.unwrap()[0];
    assert_eq!(sent.headers["accept"], "application/json");
    assert!(!sent.headers.contains_key("cookie"));
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let (m, id) = serving(ResponseTemplate::new(302).insert_header("location", "/other")).await;
    assert!(invalid(ClientDocs::for_tests().fetch(&id, ISS).await));
    assert_eq!(m.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn too_large_is_refused() {
    let m = MockServer::start().await;
    let id = format!("{}/client.json", m.uri());
    Mock::given(path("/client.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(doc(&id, 5121)))
        .mount(&m)
        .await;
    assert!(invalid(ClientDocs::for_tests().fetch(&id, ISS).await));

    // The same without a length header, a piece at a time.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let id = format!("http://{}/client.json", l.local_addr().unwrap());
    let body = doc(&id, 5121);
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let _ = s.read(&mut [0; 4096]).await;
        let _ = s
            .write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n")
            .await;
        for part in body.as_bytes().chunks(1000) {
            let _ = s.write_all(part).await;
        }
    });
    assert!(invalid(ClientDocs::for_tests().fetch(&id, ISS).await));
}

#[tokio::test]
async fn slow_answers_time_out() {
    let (_m, id) =
        serving(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(30))).await;
    let started = std::time::Instant::now();
    let r = ClientDocs::for_tests().fetch(&id, ISS).await;
    assert!(matches!(r, Err(DocError::Temporary(_))));
    assert!(started.elapsed().as_secs() < 10);
}

#[tokio::test]
async fn errors_are_temporary_or_final() {
    for (status, temporary) in [
        (429, true),
        (500, true),
        (503, true),
        (404, false),
        (410, false),
        // Often a site's protection against bots, or a passing fault.
        (401, true),
        (403, true),
        (408, true),
        (425, true),
        (204, false),
    ] {
        let (_m, id) = serving(ResponseTemplate::new(status)).await;
        let r = ClientDocs::for_tests().fetch(&id, ISS).await;
        assert_eq!(
            matches!(r, Err(DocError::Temporary(_))),
            temporary,
            "{status}"
        );
        assert!(r.is_err(), "{status}");
    }
    // Nobody answers there.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let id = format!("http://{}/client.json?who=ann", l.local_addr().unwrap());
    drop(l);
    let r = ClientDocs::for_tests().fetch(&id, ISS).await;
    let Err(DocError::Temporary(why)) = r else {
        panic!("{r:?}");
    };
    // The log says what went wrong and what to do, but not the query.
    assert!(why.contains("tcp connect error"), "{why}");
    assert!(why.contains("--client-id-documents off"), "{why}");
    assert!(!why.contains("ann"), "{why}");
}

#[tokio::test]
async fn guarded_refuses_private_addresses() {
    let docs = ClientDocs::guarded();
    for id in [
        "https://127.0.0.1/x",
        "https://10.0.0.1/x",
        "https://169.254.169.254/latest",
        "https://[::1]/x",
    ] {
        assert!(docs.is_document(id));
        assert!(invalid(docs.fetch(id, ISS).await), "{id}");
    }
    // A name is told apart only in the log: the page would otherwise say
    // which internal names exist.
    let r = docs.fetch("https://localhost/x", ISS).await;
    let Err(DocError::Temporary(why)) = r else {
        panic!("{r:?}");
    };
    assert!(why.contains("not allowed"), "{why}");
    assert!(!docs.is_document("http://127.0.0.1/x"));
    assert!(!docs.is_document("mcpc_abc"));
}

/// Uses the internet: the documents as they are published today.
#[tokio::test]
#[ignore = "uses the internet"]
async fn real_documents() {
    for id in [CLAUDE, CODE, CHATGPT] {
        let (d, keep) = ClientDocs::guarded().fetch(id, ISS).await.unwrap();
        println!(
            "{} {:?} kept {} min",
            d.name,
            d.redirect_uris,
            keep.num_minutes()
        );
    }
}
