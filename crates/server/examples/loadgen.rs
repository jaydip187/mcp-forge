//! Load generator for hosted mode.
//!
//! Creates `--tenants` tenants with one project each through the operator
//! API, opens one MCP session per tenant (path routing, so no DNS is
//! needed), then sends `tools/list` (and `tools/call` with `--upstream`)
//! at `--rate` requests a second per tenant after an initial `--burst`,
//! spreading requests over every `--url`. Prints throughput, latency
//! percentiles, 429s and errors.
//!
//! ```sh
//! cargo run --example loadgen --features hosted -- \
//!   --url http://localhost:7410 --url http://localhost:7411 \
//!   --token "$MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN" --tenants 20 --rate 10 --secs 20
//! ```

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::Parser;
use serde_json::{json, Value};

#[derive(Parser, Debug)]
struct Args {
    /// A node's base URL; repeat for several nodes (requests rotate).
    #[arg(long = "url", required = true)]
    urls: Vec<String>,
    /// Operator API token.
    #[arg(
        long,
        env = "MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN",
        hide_env_values = true
    )]
    token: String,
    #[arg(long, default_value_t = 20)]
    tenants: usize,
    /// Requests a second per tenant.
    #[arg(long, default_value_t = 10.0)]
    rate: f64,
    /// Requests each tenant sends at once at the start.
    #[arg(long, default_value_t = 5)]
    burst: usize,
    #[arg(long, default_value_t = 20)]
    secs: u64,
    /// An HTTP endpoint the tenants' `ping` tool calls (half the requests
    /// become tool calls). Without it only `tools/list` is sent.
    #[arg(long)]
    upstream: Option<String>,
}

#[derive(Default)]
struct Stats {
    ok: AtomicUsize,
    limited: AtomicUsize,
    errors: AtomicUsize,
    latencies_us: Mutex<Vec<u64>>,
}

struct Session {
    tenant: String,
    id: String,
    key: String,
}

const PROTOCOL: &str = "2025-06-18";

fn mcp_url(base: &str, tenant: &str) -> String {
    format!("{base}/t/{tenant}/mcp/load")
}

async fn operator(
    http: &reqwest::Client,
    a: &Args,
    path: &str,
    body: Value,
) -> anyhow::Result<Value> {
    let r = http
        .post(format!("{}/operator/v1{path}", a.urls[0]))
        .bearer_auth(&a.token)
        .json(&body)
        .send()
        .await?;
    let status = r.status();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    anyhow::ensure!(status.is_success(), "POST {path}: {status} {v}");
    Ok(v)
}

async fn setup(http: &reqwest::Client, a: &Args, n: usize) -> anyhow::Result<Session> {
    let run = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let tenant = format!("load{run}{n}");
    operator(
        http,
        a,
        "/tenants",
        json!({ "slug": tenant, "name": tenant }),
    )
    .await?;
    let mut tools = vec![];
    if let Some(u) = &a.upstream {
        tools.push(json!({
            "name": "ping", "description": "Calls the load test upstream",
            "kind": { "type": "http", "method": "GET", "base_url": u, "path_template": "/" }
        }));
    }
    let bundle = json!({ "version": 1, "tools": tools }).to_string();
    operator(
        http,
        a,
        &format!("/tenants/{tenant}/projects?dry_run=false"),
        json!({ "slug": "load", "name": "Load", "bundle": bundle }),
    )
    .await?;
    let key = operator(
        http,
        a,
        &format!("/tenants/{tenant}/projects/load/keys"),
        json!({ "name": "loadgen" }),
    )
    .await?["key"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let r = http
        .post(mcp_url(&a.urls[n % a.urls.len()], &tenant))
        .bearer_auth(&key)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", PROTOCOL)
        .json(
            &json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": PROTOCOL, "capabilities": {},
            "clientInfo": { "name": "loadgen", "version": "1" } } }),
        )
        .send()
        .await?;
    anyhow::ensure!(r.status().is_success(), "initialize: {}", r.status());
    let id = r
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let _ = r.bytes().await;
    let s = Session { tenant, id, key };
    send(
        http,
        &a.urls[0],
        &s,
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await?;
    Ok(s)
}

async fn send(
    http: &reqwest::Client,
    base: &str,
    s: &Session,
    body: Value,
) -> anyhow::Result<reqwest::StatusCode> {
    let mut req = http
        .post(mcp_url(base, &s.tenant))
        .bearer_auth(&s.key)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", PROTOCOL)
        .json(&body);
    if !s.id.is_empty() {
        req = req.header("mcp-session-id", &s.id);
    }
    let r = req.send().await?;
    let status = r.status();
    // Read the whole reply (JSON or a short SSE stream).
    let _ = r.bytes().await?;
    Ok(status)
}

fn pct(sorted: &[u64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i] as f64 / 1000.0
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a = Arc::new(Args::parse());
    let http = reqwest::Client::builder()
        .pool_max_idle_per_host(256)
        .timeout(Duration::from_secs(30))
        .build()?;
    eprintln!("setting up {} tenants…", a.tenants);
    let mut sessions = Vec::with_capacity(a.tenants);
    for n in 0..a.tenants {
        sessions.push(Arc::new(setup(&http, &a, n).await?));
    }
    let stats = Arc::new(Stats::default());
    let started = Instant::now();
    let until = started + Duration::from_secs(a.secs);
    let mut tasks = vec![];
    for (n, s) in sessions.into_iter().enumerate() {
        let (a, http, stats) = (a.clone(), http.clone(), stats.clone());
        tasks.push(tokio::spawn(async move {
            let mut sent = 0usize;
            let mut inflight = vec![];
            let gap = Duration::from_secs_f64(1.0 / a.rate.max(0.001));
            let mut next = Instant::now();
            while Instant::now() < until {
                let burst = if sent == 0 { a.burst.max(1) } else { 1 };
                for _ in 0..burst {
                    let call = a.upstream.is_some() && sent % 2 == 1;
                    let body = if call {
                        json!({ "jsonrpc": "2.0", "id": sent + 1, "method": "tools/call", "params": { "name": "ping", "arguments": {} } })
                    } else {
                        json!({ "jsonrpc": "2.0", "id": sent + 1, "method": "tools/list" })
                    };
                    let base = a.urls[(n + sent) % a.urls.len()].clone();
                    let (http, stats, s) = (http.clone(), stats.clone(), s.clone());
                    // Open loop: a slow reply doesn't slow the sender.
                    inflight.push(tokio::spawn(async move {
                        let t = Instant::now();
                        let r = send(&http, &base, &s, body).await;
                        let us = t.elapsed().as_micros() as u64;
                        match r {
                            Ok(st) if st.is_success() => {
                                stats.ok.fetch_add(1, Ordering::Relaxed);
                                stats.latencies_us.lock().unwrap().push(us);
                            }
                            Ok(st) if st.as_u16() == 429 => {
                                stats.limited.fetch_add(1, Ordering::Relaxed);
                            }
                            _ => {
                                stats.errors.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }));
                    sent += 1;
                }
                next += gap;
                tokio::time::sleep_until(next.into()).await;
            }
            for t in inflight {
                let _ = t.await;
            }
        }));
    }
    for t in tasks {
        t.await?;
    }
    let elapsed = started.elapsed().as_secs_f64();
    let mut l = stats.latencies_us.lock().unwrap().clone();
    l.sort_unstable();
    let (ok, limited, errors) = (
        stats.ok.load(Ordering::Relaxed),
        stats.limited.load(Ordering::Relaxed),
        stats.errors.load(Ordering::Relaxed),
    );
    println!("nodes        {}", a.urls.len());
    println!(
        "tenants      {} at {} req/s, burst {}",
        a.tenants, a.rate, a.burst
    );
    println!("duration     {elapsed:.1} s");
    println!(
        "requests     {} ({:.0}/s)",
        ok + limited + errors,
        (ok + limited + errors) as f64 / elapsed
    );
    println!("ok           {ok}");
    println!("429          {limited}");
    println!("errors       {errors}");
    println!(
        "latency ms   p50 {:.1}  p95 {:.1}  p99 {:.1}  max {:.1}",
        pct(&l, 0.50),
        pct(&l, 0.95),
        pct(&l, 0.99),
        pct(&l, 1.0)
    );
    Ok(())
}
