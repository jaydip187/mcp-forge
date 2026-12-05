//! Usage for billing: the call log rolled up per tenant, project, tool and
//! hour (hosted mode). Recomputing an hour replaces its rows, so it can be
//! run again whenever late calls may have arrived.

use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use forge_core::TenantId;
use sqlx::Row;
use uuid::Uuid;

use crate::{OperatorStore, StoreError};

/// Upper bounds of the latency buckets, in ms; one more bucket holds
/// everything slower.
pub const LATENCY_BOUNDS_MS: [u64; 11] = [5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10_000];
const BUCKETS: usize = LATENCY_BOUNDS_MS.len() + 1;

/// Most rows one usage page returns.
pub const MAX_USAGE_PAGE: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Granularity {
    #[default]
    Hour,
    Day,
}

impl Granularity {
    fn unit(self) -> &'static str {
        match self {
            Self::Hour => "hour",
            Self::Day => "day",
        }
    }
}

/// Where a usage page starts: just after this row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageCursor {
    pub period: DateTime<Utc>,
    pub tenant_id: String,
    pub project_id: String,
    pub tool: String,
}

impl UsageCursor {
    /// An opaque token for APIs.
    pub fn token(&self) -> String {
        let raw = format!(
            "{}\n{}\n{}\n{}",
            self.period.timestamp(),
            self.tenant_id,
            self.project_id,
            self.tool
        );
        raw.bytes().map(|b| format!("{b:02x}")).collect()
    }

    pub fn parse(token: &str) -> Option<Self> {
        if !token.len().is_multiple_of(2) || token.len() > 2048 {
            return None;
        }
        let bytes: Option<Vec<u8>> = (0..token.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(token.get(i..i + 2)?, 16).ok())
            .collect();
        let s = String::from_utf8(bytes?).ok()?;
        let mut it = s.splitn(4, '\n');
        let period = DateTime::from_timestamp(it.next()?.parse().ok()?, 0)?;
        Some(Self {
            period,
            tenant_id: it.next()?.to_owned(),
            project_id: it.next()?.to_owned(),
            tool: it.next()?.to_owned(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct UsageQuery {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub tenant: Option<TenantId>,
    pub granularity: Granularity,
    pub after: Option<UsageCursor>,
    pub limit: u32,
}

/// Usage of one tool in one period.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct UsageRow {
    pub period: DateTime<Utc>,
    pub tenant_id: String,
    pub tenant_slug: String,
    pub project_id: Uuid,
    pub project_slug: String,
    pub tool: String,
    pub calls: i64,
    pub errors: i64,
    /// Not approved.
    pub denied: i64,
    /// Refused by the workspace's limits.
    pub rate_limited: i64,
    pub duration_ms_sum: i64,
    pub response_chars_sum: i64,
    /// Calls per latency bucket ([`LATENCY_BOUNDS_MS`], then slower).
    pub buckets: [i64; BUCKETS],
}

impl UsageRow {
    /// The latency (a bucket's upper bound, ms) under which `q` of the
    /// calls finished; `None` with no calls or above the last bound.
    pub fn percentile(&self, q: f64) -> Option<u64> {
        if self.calls <= 0 {
            return None;
        }
        let rank = ((q * self.calls as f64).ceil() as i64).clamp(1, self.calls);
        let mut seen = 0;
        for (i, n) in self.buckets.iter().enumerate() {
            seen += n;
            if seen >= rank {
                return LATENCY_BOUNDS_MS.get(i).copied();
            }
        }
        None
    }

    pub fn cursor(&self) -> UsageCursor {
        UsageCursor {
            period: self.period,
            tenant_id: self.tenant_id.clone(),
            project_id: self.project_id.to_string(),
            tool: self.tool.clone(),
        }
    }
}

fn bucket_columns() -> String {
    (0..BUCKETS)
        .map(|i| format!("b{i:02}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn bucket_counts() -> String {
    let mut parts = vec![];
    let mut low: Option<u64> = None;
    for b in LATENCY_BOUNDS_MS {
        parts.push(match low {
            None => format!("count(*) FILTER (WHERE duration_ms <= {b})"),
            Some(l) => format!("count(*) FILTER (WHERE duration_ms > {l} AND duration_ms <= {b})"),
        });
        low = Some(b);
    }
    parts.push(format!(
        "count(*) FILTER (WHERE duration_ms > {})",
        LATENCY_BOUNDS_MS[LATENCY_BOUNDS_MS.len() - 1]
    ));
    parts.join(", ")
}

fn hour_floor(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(TimeDelta::hours(1)).unwrap_or(t)
}

impl OperatorStore {
    /// Recomputes usage for the hours from `from`'s to before `to`'s
    /// (both rounded down to the hour); the number of rows written.
    pub async fn rollup_hours(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<u64, StoreError> {
        let (from, to) = (hour_floor(from), hour_floor(to));
        let cols = bucket_columns();
        let updates = (0..BUCKETS)
            .map(|i| format!("b{i:02} = EXCLUDED.b{i:02}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "INSERT INTO usage_rollups (tenant_id, project_id, tool_name, hour, calls, errors, denied, \
             rate_limited, duration_ms_sum, response_chars_sum, {cols}) \
             SELECT tenant_id, project_id, tool_name, date_trunc('hour', ts, 'UTC'), count(*), \
             count(*) FILTER (WHERE status IN ('error', 'unknown_tool')), \
             count(*) FILTER (WHERE status = 'not_approved'), \
             count(*) FILTER (WHERE status = 'limited'), \
             coalesce(sum(duration_ms), 0), coalesce(sum(response_chars), 0), {buckets} \
             FROM call_log WHERE ts >= $1 AND ts < $2 \
             GROUP BY tenant_id, project_id, tool_name, date_trunc('hour', ts, 'UTC') \
             ON CONFLICT (tenant_id, project_id, tool_name, hour) DO UPDATE SET \
             calls = EXCLUDED.calls, errors = EXCLUDED.errors, denied = EXCLUDED.denied, \
             rate_limited = EXCLUDED.rate_limited, duration_ms_sum = EXCLUDED.duration_ms_sum, \
             response_chars_sum = EXCLUDED.response_chars_sum, {updates}",
            buckets = bucket_counts()
        );
        Ok(sqlx::query(&sql)
            .bind(from)
            .bind(to)
            .execute(self.pool())
            .await?
            .rows_affected())
    }

    /// Usage rows in `[from, to)`, ordered by period, tenant, project and
    /// tool, after `q.after`.
    pub async fn usage(&self, q: &UsageQuery) -> Result<Vec<UsageRow>, StoreError> {
        let sums = (0..BUCKETS)
            .map(|i| format!("sum(u.b{i:02})::bigint AS b{i:02}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT * FROM ( \
               SELECT date_trunc('{unit}', u.hour, 'UTC') AS period, u.tenant_id, t.slug AS tenant_slug, \
                 u.project_id, coalesce(p.slug, '') AS project_slug, u.tool_name, \
                 sum(u.calls)::bigint AS calls, sum(u.errors)::bigint AS errors, \
                 sum(u.denied)::bigint AS denied, sum(u.rate_limited)::bigint AS rate_limited, \
                 sum(u.duration_ms_sum)::bigint AS duration_ms_sum, \
                 sum(u.response_chars_sum)::bigint AS response_chars_sum, {sums} \
               FROM usage_rollups u \
               JOIN tenants t ON t.id = u.tenant_id \
               LEFT JOIN projects p ON p.tenant_id = u.tenant_id AND p.id = u.project_id \
               WHERE u.hour >= $1 AND u.hour < $2 AND ($3::text IS NULL OR u.tenant_id = $3) \
               GROUP BY 1, 2, 3, 4, 5, 6) r \
             WHERE $4::timestamptz IS NULL \
                OR (r.period, r.tenant_id, r.project_id, r.tool_name) > ($4, $5, $6, $7) \
             ORDER BY r.period, r.tenant_id, r.project_id, r.tool_name \
             LIMIT $8",
            unit = q.granularity.unit()
        );
        let after = q.after.as_ref();
        let rows = sqlx::query(&sql)
            .bind(q.from)
            .bind(q.to)
            .bind(q.tenant.map(|t| t.0.to_string()))
            .bind(after.map(|a| a.period))
            .bind(after.map(|a| a.tenant_id.clone()))
            .bind(after.map(|a| a.project_id.clone()))
            .bind(after.map(|a| a.tool.clone()))
            .bind(i64::from(q.limit.clamp(1, MAX_USAGE_PAGE)))
            .fetch_all(self.pool())
            .await?;
        rows.iter()
            .map(|r| {
                let mut buckets = [0i64; BUCKETS];
                for (i, b) in buckets.iter_mut().enumerate() {
                    *b = r.try_get(format!("b{i:02}").as_str())?;
                }
                Ok(UsageRow {
                    period: r.try_get("period")?,
                    tenant_id: r.try_get("tenant_id")?,
                    tenant_slug: r.try_get("tenant_slug")?,
                    project_id: crate::parse_id(&r.try_get::<String, _>("project_id")?)?,
                    project_slug: r.try_get("project_slug")?,
                    tool: r.try_get("tool_name")?,
                    calls: r.try_get("calls")?,
                    errors: r.try_get("errors")?,
                    denied: r.try_get("denied")?,
                    rate_limited: r.try_get("rate_limited")?,
                    duration_ms_sum: r.try_get("duration_ms_sum")?,
                    response_chars_sum: r.try_get("response_chars_sum")?,
                    buckets,
                })
            })
            .collect()
    }
}

impl OperatorStore {
    /// How far job `name` got, if it ever ran.
    pub async fn watermark(&self, name: &str) -> Result<Option<DateTime<Utc>>, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT at FROM job_watermarks WHERE name = $1")
                .bind(name)
                .fetch_optional(self.pool())
                .await?,
        )
    }

    pub async fn set_watermark(&self, name: &str, at: DateTime<Utc>) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO job_watermarks (name, at) VALUES ($1, $2) \
             ON CONFLICT (name) DO UPDATE SET at = excluded.at",
        )
        .bind(name)
        .bind(at)
        .execute(self.pool())
        .await?;
        Ok(())
    }
}
