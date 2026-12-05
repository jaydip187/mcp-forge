//! A TCP proxy in front of Redis that can delay replies or silently stop
//! forwarding on the connections it already has (a blackholed flow: no
//! FIN, no RST), while new connections go through.
#![allow(dead_code)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub struct Proxy {
    pub port: u16,
    delay_ms: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
}

impl Proxy {
    pub async fn start(upstream: String) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let delay_ms = Arc::new(AtomicU64::new(0));
        let generation = Arc::new(AtomicU64::new(0));
        let (d, g) = (delay_ms.clone(), generation.clone());
        tokio::spawn(async move {
            loop {
                let Ok((client, _)) = l.accept().await else {
                    return;
                };
                let Ok(server) = TcpStream::connect(&upstream).await else {
                    continue;
                };
                let mine = g.load(Ordering::SeqCst);
                let (cr, cw) = client.into_split();
                let (sr, sw) = server.into_split();
                tokio::spawn(pipe(cr, sw, Arc::new(AtomicU64::new(0)), g.clone(), mine));
                tokio::spawn(pipe(sr, cw, d.clone(), g.clone(), mine));
            }
        });
        Self {
            port,
            delay_ms,
            generation,
        }
    }

    pub fn url(&self) -> String {
        format!("redis://127.0.0.1:{}", self.port)
    }

    /// Delays every reply chunk by `d`.
    pub fn delay(&self, d: Duration) {
        self.delay_ms.store(d.as_millis() as u64, Ordering::SeqCst);
    }

    /// Existing connections stop forwarding (but stay open).
    pub fn blackhole_existing(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
}

async fn pipe(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    delay_ms: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
    mine: u64,
) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if generation.load(Ordering::SeqCst) != mine {
            // Blackholed: hold both ends open and drop everything.
            loop {
                if from.read(&mut buf).await.map_or(true, |n| n == 0) {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
            }
        }
        let d = delay_ms.load(Ordering::SeqCst);
        if d > 0 {
            tokio::time::sleep(Duration::from_millis(d)).await;
        }
        if to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

pub fn redis_url() -> Option<String> {
    let u = std::env::var("MCP_FORGE_TEST_REDIS_URL").ok();
    if u.is_none() {
        eprintln!("skipped: MCP_FORGE_TEST_REDIS_URL not set");
    }
    u
}

/// `host:port` of a `redis://host:port` URL.
pub fn addr(url: &str) -> String {
    url.trim_start_matches("redis://")
        .trim_end_matches('/')
        .to_owned()
}
