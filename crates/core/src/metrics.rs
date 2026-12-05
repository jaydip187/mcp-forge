//! A small in-process metrics registry rendered as Prometheus text.
//! Counters and one histogram, process-wide; no tenant labels, so series
//! stay few.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Most label combinations one family keeps; more go to `other`.
const MAX_SERIES: usize = 200;

/// A counter keyed by label values.
pub struct Family {
    name: &'static str,
    help: &'static str,
    labels: &'static [&'static str],
    values: Mutex<BTreeMap<Vec<String>, u64>>,
}

impl Family {
    pub const fn new(
        name: &'static str,
        help: &'static str,
        labels: &'static [&'static str],
    ) -> Self {
        Self {
            name,
            help,
            labels,
            values: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn inc(&self, values: &[&str]) {
        let mut key: Vec<String> = values.iter().map(|v| (*v).to_owned()).collect();
        let mut m = self.values.lock().expect("metrics poisoned");
        if !m.contains_key(&key) && m.len() >= MAX_SERIES {
            key = vec!["other".to_owned(); self.labels.len()];
        }
        *m.entry(key).or_insert(0) += 1;
    }

    /// The count for these label values (tests).
    pub fn get(&self, values: &[&str]) -> u64 {
        let key: Vec<String> = values.iter().map(|v| (*v).to_owned()).collect();
        self.values
            .lock()
            .expect("metrics poisoned")
            .get(&key)
            .copied()
            .unwrap_or(0)
    }

    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "# HELP {} {}", self.name, self.help);
        let _ = writeln!(out, "# TYPE {} counter", self.name);
        for (vals, n) in self.values.lock().expect("metrics poisoned").iter() {
            let labels: Vec<String> = self
                .labels
                .iter()
                .zip(vals)
                .map(|(k, v)| format!("{k}=\"{}\"", escape(v)))
                .collect();
            let _ = writeln!(out, "{}{{{}}} {n}", self.name, labels.join(","));
        }
    }
}

/// Upper bounds, in seconds.
const DURATION_BOUNDS: [f64; 12] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0,
];

/// A fixed-bucket histogram of durations.
pub struct Histogram {
    name: &'static str,
    help: &'static str,
    buckets: [AtomicU64; DURATION_BOUNDS.len()],
    count: AtomicU64,
    sum_micros: AtomicU64,
}

impl Histogram {
    pub const fn new(name: &'static str, help: &'static str) -> Self {
        Self {
            name,
            help,
            buckets: [const { AtomicU64::new(0) }; DURATION_BOUNDS.len()],
            count: AtomicU64::new(0),
            sum_micros: AtomicU64::new(0),
        }
    }

    pub fn observe_ms(&self, ms: u64) {
        let secs = ms as f64 / 1000.0;
        for (b, bound) in self.buckets.iter().zip(DURATION_BOUNDS) {
            if secs <= bound {
                b.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum_micros
            .fetch_add(ms.saturating_mul(1000), Ordering::Relaxed);
    }

    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "# HELP {} {}", self.name, self.help);
        let _ = writeln!(out, "# TYPE {} histogram", self.name);
        for (b, bound) in self.buckets.iter().zip(DURATION_BOUNDS) {
            let _ = writeln!(
                out,
                "{}_bucket{{le=\"{bound}\"}} {}",
                self.name,
                b.load(Ordering::Relaxed)
            );
        }
        let count = self.count();
        let _ = writeln!(out, "{}_bucket{{le=\"+Inf\"}} {count}", self.name);
        let sum = self.sum_micros.load(Ordering::Relaxed) as f64 / 1_000_000.0;
        let _ = writeln!(out, "{}_sum {sum}", self.name);
        let _ = writeln!(out, "{}_count {count}", self.name);
    }
}

fn escape(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

/// A single counter or gauge line with its HELP and TYPE.
pub fn render_value(out: &mut String, name: &str, kind: &str, help: &str, labels: &str, v: u64) {
    let _ = writeln!(out, "# HELP {name} {help}");
    let _ = writeln!(out, "# TYPE {name} {kind}");
    if labels.is_empty() {
        let _ = writeln!(out, "{name} {v}");
    } else {
        let _ = writeln!(out, "{name}{{{labels}}} {v}");
    }
}

pub static HTTP_REQUESTS: Family = Family::new(
    "forge_http_requests_total",
    "HTTP requests by route and status class.",
    &["route", "status"],
);
pub static MCP_REQUESTS: Family = Family::new(
    "forge_mcp_requests_total",
    "MCP endpoint requests by HTTP method.",
    &["method"],
);
pub static TOOL_CALLS: Family = Family::new(
    "forge_tool_calls_total",
    "Tool calls by outcome.",
    &["status"],
);
pub static TOOL_CALL_DURATION: Histogram =
    Histogram::new("forge_tool_call_duration_seconds", "Tool call duration.");
pub static RATE_LIMITED: Family = Family::new(
    "forge_rate_limited_total",
    "Requests and tool calls refused by a workspace's limits.",
    &["kind"],
);
pub static KMS_CALLS: Family = Family::new(
    "forge_kms_calls_total",
    "Key provider calls by operation and result.",
    &["op", "result"],
);
pub static WEBHOOK_DELIVERIES: Family = Family::new(
    "forge_webhook_deliveries_total",
    "Webhook delivery attempts by result.",
    &["result"],
);

/// Every registered metric, in Prometheus text format.
pub fn render(out: &mut String) {
    for f in [
        &HTTP_REQUESTS,
        &MCP_REQUESTS,
        &TOOL_CALLS,
        &RATE_LIMITED,
        &KMS_CALLS,
        &WEBHOOK_DELIVERIES,
    ] {
        f.render(out);
    }
    TOOL_CALL_DURATION.render(out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_prometheus_text() {
        static F: Family = Family::new("t_total", "Things.", &["kind", "result"]);
        F.inc(&["a", "ok"]);
        F.inc(&["a", "ok"]);
        F.inc(&["b\"x", "err"]);
        let mut out = String::new();
        F.render(&mut out);
        assert_eq!(
            out,
            "# HELP t_total Things.\n# TYPE t_total counter\n\
             t_total{kind=\"a\",result=\"ok\"} 2\n\
             t_total{kind=\"b\\\"x\",result=\"err\"} 1\n"
        );
        static H: Histogram = Histogram::new("t_seconds", "Time.");
        H.observe_ms(7);
        H.observe_ms(40_000);
        let mut out = String::new();
        H.render(&mut out);
        assert!(out.contains("t_seconds_bucket{le=\"0.005\"} 0\n"), "{out}");
        assert!(out.contains("t_seconds_bucket{le=\"0.01\"} 1\n"), "{out}");
        assert!(out.contains("t_seconds_bucket{le=\"30\"} 1\n"), "{out}");
        assert!(out.contains("t_seconds_bucket{le=\"+Inf\"} 2\n"), "{out}");
        assert!(out.contains("t_seconds_sum 40.007\n"), "{out}");
        assert!(out.contains("t_seconds_count 2\n"), "{out}");
    }

    #[test]
    fn series_are_capped() {
        static F: Family = Family::new("c_total", "Capped.", &["k"]);
        for i in 0..MAX_SERIES + 5 {
            F.inc(&[&i.to_string()]);
        }
        assert_eq!(F.get(&["other"]), 5);
    }
}
