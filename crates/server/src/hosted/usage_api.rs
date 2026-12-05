//! `GET /operator/v1/usage`: usage for billing, hourly or daily, as JSON
//! pages or one CSV.

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use forge_store::{Granularity, UsageCursor, UsageQuery, UsageRow};
use serde::Deserialize;
use serde_json::{json, Value};

use super::operator_api::{tenant, OpError, OpResult, Operator};
use super::HostedState;

/// Rows a CSV export may hold.
const MAX_CSV_ROWS: usize = 100_000;
/// Widest range one request may cover.
const MAX_RANGE_DAYS: i64 = 400;

pub fn router() -> Router<HostedState> {
    Router::new().route("/usage", get(usage))
}

#[derive(Deserialize)]
struct UsageParams {
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    tenant: Option<String>,
    granularity: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
}

fn row_json(r: &UsageRow) -> Value {
    json!({
        "period": r.period.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "tenant": r.tenant_slug,
        "tenant_id": r.tenant_id,
        "project": r.project_slug,
        "project_id": r.project_id,
        "tool": r.tool,
        "calls": r.calls,
        "errors": r.errors,
        "denied": r.denied,
        "rate_limited": r.rate_limited,
        "duration_ms_sum": r.duration_ms_sum,
        "response_chars_sum": r.response_chars_sum,
        "p50_ms": r.percentile(0.50),
        "p95_ms": r.percentile(0.95),
        "p99_ms": r.percentile(0.99),
    })
}

const CSV_HEADER: &str = "period,tenant,tenant_id,project,project_id,tool,calls,errors,denied,\
                          rate_limited,duration_ms_sum,response_chars_sum,p50_ms,p95_ms,p99_ms";

/// One CSV field: quoted when it holds a comma, quote or line break, and
/// prefixed with ' when a spreadsheet would read it as a formula.
fn field(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@']) {
        format!("'{s}")
    } else {
        s.to_owned()
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

fn row_csv(r: &UsageRow) -> String {
    let opt = |v: Option<u64>| v.map(|v| v.to_string()).unwrap_or_default();
    [
        r.period.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        field(&r.tenant_slug),
        r.tenant_id.clone(),
        field(&r.project_slug),
        r.project_id.to_string(),
        field(&r.tool),
        r.calls.to_string(),
        r.errors.to_string(),
        r.denied.to_string(),
        r.rate_limited.to_string(),
        r.duration_ms_sum.to_string(),
        r.response_chars_sum.to_string(),
        opt(r.percentile(0.50)),
        opt(r.percentile(0.95)),
        opt(r.percentile(0.99)),
    ]
    .join(",")
}

async fn usage(
    op: Operator,
    State(s): State<HostedState>,
    headers: HeaderMap,
    Query(p): Query<UsageParams>,
) -> OpResult<Response> {
    op.need("usage:read")?;
    let to = p.to.unwrap_or_else(Utc::now);
    let from = p.from.unwrap_or(to - Duration::days(1));
    if from >= to {
        return Err(OpError::BadRequest("from must be before to".into()));
    }
    if to - from > Duration::days(MAX_RANGE_DAYS) {
        return Err(OpError::BadRequest(format!(
            "a range covers at most {MAX_RANGE_DAYS} days"
        )));
    }
    let granularity = match p.granularity.as_deref().unwrap_or("hour") {
        "hour" => Granularity::Hour,
        "day" => Granularity::Day,
        g => {
            return Err(OpError::BadRequest(format!(
                "granularity must be hour or day (got {g:?})"
            )))
        }
    };
    let tenant = match p.tenant.as_deref().filter(|t| !t.is_empty()) {
        Some(t) => Some(tenant(&s, t).await?.id),
        None => None,
    };
    let after = match p.cursor.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => {
            Some(UsageCursor::parse(c).ok_or_else(|| OpError::BadRequest("bad cursor".into()))?)
        }
        None => None,
    };
    let mut q = UsageQuery {
        from,
        to,
        tenant,
        granularity,
        after,
        limit: p.limit.unwrap_or(100).clamp(1, forge_store::MAX_USAGE_PAGE),
    };
    let op_store = s.store.operator();
    let csv = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/csv"));
    if csv {
        q.limit = forge_store::MAX_USAGE_PAGE;
        let mut out = String::from(CSV_HEADER);
        out.push('\n');
        let mut n = 0;
        loop {
            let page = op_store.usage(&q).await?;
            n += page.len();
            if n > MAX_CSV_ROWS {
                return Ok((
                    axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                    Json(json!({ "error": { "code": "too_large",
                        "message": format!("more than {MAX_CSV_ROWS} rows; narrow the range or use JSON pages") } })),
                )
                    .into_response());
            }
            for r in &page {
                out.push_str(&row_csv(r));
                out.push('\n');
            }
            match page.last() {
                Some(last) if page.len() as u32 == q.limit => q.after = Some(last.cursor()),
                _ => break,
            }
        }
        return Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], out).into_response());
    }
    let page = op_store.usage(&q).await?;
    let next = (page.len() as u32 == q.limit)
        .then(|| page.last().map(|r| r.cursor().token()))
        .flatten();
    Ok(Json(json!({
        "items": page.iter().map(row_json).collect::<Vec<_>>(),
        "next_cursor": next,
    }))
    .into_response())
}
