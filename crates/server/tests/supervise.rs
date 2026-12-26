//! The real program's log files, and `serve --restart-on-crash`.

mod serve_common;

use std::process::Stdio;
use std::time::Duration;

use serve_common::{free_port, program, Watched};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::test]
async fn crashed_server_comes_back() {
    let mut w = Watched::start(free_port(), &[]).await;
    let first = w.server(1).await;
    w.listens().await;
    w.kill(first);
    let second = w.server(2).await;
    assert_ne!(first, second);
    w.listens().await;
    let log = w.log();
    assert!(
        log.contains("the server crashed; starting it again"),
        "{log}"
    );
    assert!(w.parent.try_wait().unwrap().is_none());
}

#[tokio::test]
async fn bad_setting_is_not_retried() {
    // The port is taken.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut w = Watched::start(taken.local_addr().unwrap().port(), &[]).await;
    let status = tokio::time::timeout(Duration::from_secs(20), w.parent.wait())
        .await
        .expect("gives up")
        .unwrap();
    assert_eq!(status.code(), Some(1));
    let log = w.log();
    assert!(log.contains("not trying again"), "{log}");
    assert_eq!(log.matches("watching the server").count(), 1, "{log}");
}

/// What the parent does to stop the server, and that it isn't a crash.
#[tokio::test]
async fn a_watched_server_stops_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = program(dir.path(), free_port(), &[])
        .env("MCP_FORGE_SUPERVISED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(server.stdout.take().unwrap()).lines();
    let said = tokio::time::timeout(Duration::from_secs(20), out.next_line());
    assert_eq!(
        said.await.unwrap().unwrap().as_deref(),
        Some("mcp-forge: listening")
    );
    let mut stdin = server.stdin.take().unwrap();
    stdin.write_all(b"stop\n").await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(20), server.wait());
    assert_eq!(status.await.unwrap().unwrap().code(), Some(0));
}

// Windows can't send Ctrl+C to one other program.
#[cfg(unix)]
#[tokio::test]
async fn normal_stop_stops_both() {
    let port = free_port();
    let mut w = Watched::start(port, &[]).await;
    w.server(1).await;
    w.listens().await;
    let parent = w.parent.id().unwrap().to_string();
    let sent = std::process::Command::new("kill")
        .args(["-TERM", &parent])
        .status()
        .unwrap();
    assert!(sent.success());
    let status = tokio::time::timeout(Duration::from_secs(20), w.parent.wait());
    assert_eq!(status.await.unwrap().unwrap().code(), Some(0));
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
}

#[tokio::test]
async fn unwritable_folder_still_serves() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a-file");
    std::fs::write(&file, "").unwrap();
    let port = free_port();
    let mut server = program(dir.path(), port, &["--log-dir", file.to_str().unwrap()])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(server.stderr.take().unwrap()).lines();
    let first = tokio::time::timeout(Duration::from_secs(20), err.next_line());
    let first = first.await.unwrap().unwrap().unwrap();
    assert!(first.starts_with("Not writing log files"), "{first}");
    serve_common::listens(port).await;
    server.kill().await.unwrap();
}

#[tokio::test]
async fn stdio_writes_no_files() {
    let dir = tempfile::tempdir().unwrap();
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_mcp-forge"))
        .args(["stdio", "--project", "nope", "--data-dir"])
        .arg(dir.path())
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    assert!(!out.status.success());
    assert!(!dir.path().join("logs").exists());
}
