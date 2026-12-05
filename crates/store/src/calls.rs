use crate::tenant::TenantStore;
use chrono::{DateTime, Duration, Utc};
#[cfg(feature = "pg")]
use forge_core::TenantId;
use forge_core::{ApprovalDecision, ApprovalRecord, CallEntry, CallStatus, MAX_CALLS_PER_PROJECT};
use sqlx::QueryBuilder;
use uuid::Uuid;

use crate::{from_json, parse_id, to_json, Store, StoreError};

/// Most calls returned by one listing.
pub const MAX_CALL_PAGE: u32 = 500;

/// Narrows a call listing. Empty fields match everything.
#[derive(Debug, Clone, Default)]
pub struct CallFilter {
    pub tool: Option<String>,
    pub status: Option<CallStatus>,
    pub origin: Option<String>,
    /// Only calls at or after this time.
    pub since: Option<DateTime<Utc>>,
    /// Only calls strictly before this time (paging backwards).
    pub before: Option<DateTime<Utc>>,
}

/// The fields the summary needs, one per call.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CallStat {
    pub ts: DateTime<Utc>,
    pub tool_name: String,
    pub status: String,
    pub duration_ms: i64,
}

#[derive(sqlx::FromRow)]
struct CallRow {
    id: String,
    project_id: String,
    ts: DateTime<Utc>,
    tool_id: Option<String>,
    tool_name: String,
    origin: String,
    client: Option<String>,
    arguments: String,
    status: String,
    duration_ms: i64,
    response_chars: i64,
    upstream_status: Option<i64>,
    error: Option<String>,
    approval: Option<String>,
    approved_by: Option<String>,
    approval_wait_ms: Option<i64>,
    api_key: Option<String>,
    parent_id: Option<String>,
    trace_id: Option<String>,
}

impl TryFrom<CallRow> for CallEntry {
    type Error = StoreError;
    fn try_from(r: CallRow) -> Result<Self, StoreError> {
        Ok(CallEntry {
            id: parse_id(&r.id)?,
            project_id: parse_id(&r.project_id)?,
            ts: r.ts,
            tool_id: r.tool_id.as_deref().map(parse_id).transpose()?,
            tool_name: r.tool_name,
            origin: r.origin,
            client: r.client,
            arguments: from_json(&r.arguments, "call arguments")?,
            status: CallStatus::parse(&r.status)
                .ok_or_else(|| StoreError::Corrupt(format!("bad call status {:?}", r.status)))?,
            duration_ms: r.duration_ms.max(0) as u64,
            response_chars: r.response_chars.max(0) as u64,
            upstream_status: r.upstream_status.and_then(|s| u16::try_from(s).ok()),
            error: r.error,
            approval: r
                .approval
                .as_deref()
                .and_then(ApprovalDecision::parse)
                .map(|decision| ApprovalRecord {
                    decision,
                    decided_by: r.approved_by,
                    wait_ms: r.approval_wait_ms.unwrap_or(0).max(0) as u64,
                }),
            api_key: r.api_key,
            parent_id: r.parent_id.as_deref().map(parse_id).transpose()?,
            trace_id: r.trace_id,
        })
    }
}

const COLUMNS: &str = "id, project_id, ts, tool_id, tool_name, origin, client, arguments, status, \
                       duration_ms, response_chars, upstream_status, error, approval, approved_by, \
                       approval_wait_ms, api_key, parent_id, trace_id";

impl Store {
    /// Applies every project's `call_log_days` (0 clears its log) and the
    /// per-project cap.
    pub async fn prune_call_logs(&self, now: DateTime<Utc>) -> Result<u64, StoreError> {
        let mut gone = 0;
        let local = self.local();
        for p in local.list_projects().await? {
            let before = now - Duration::days(i64::from(p.settings.call_log_days));
            gone += local
                .prune_calls(p.id, before, MAX_CALLS_PER_PROJECT)
                .await?;
        }
        Ok(gone)
    }
}

impl TenantStore {
    pub async fn append_call(&self, e: &CallEntry) -> Result<(), StoreError> {
        forge_core::metrics::TOOL_CALLS.inc(&[e.status.as_str()]);
        forge_core::metrics::TOOL_CALL_DURATION.observe_ms(e.duration_ms);
        #[cfg(feature = "pg")]
        if let Some(sink) = self.store.call_sink() {
            // Queued, or dropped when full; a closed queue (the writer is
            // gone) falls through to a direct insert.
            if sink.send(self.tenant, e).is_ok() {
                return Ok(());
            }
        }
        with_db!(self, |conn| {
            sqlx::query(&format!(
            "INSERT INTO call_log ({COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)"
        ))
        .bind(e.id.to_string())
        .bind(e.project_id.to_string())
        .bind(e.ts)
        .bind(e.tool_id.map(|i| i.to_string()))
        .bind(&e.tool_name)
        .bind(&e.origin)
        .bind(&e.client)
        .bind(to_json(&e.arguments))
        .bind(e.status.as_str())
        .bind(i64::try_from(e.duration_ms).unwrap_or(i64::MAX))
        .bind(i64::try_from(e.response_chars).unwrap_or(i64::MAX))
        .bind(e.upstream_status.map(i64::from))
        .bind(&e.error)
        .bind(e.approval.as_ref().map(|a| a.decision.as_str()))
        .bind(e.approval.as_ref().and_then(|a| a.decided_by.clone()))
        .bind(
            e.approval
                .as_ref()
                .map(|a| i64::try_from(a.wait_ms).unwrap_or(i64::MAX)),
        )
        .bind(&e.api_key)
        .bind(e.parent_id.map(|i| i.to_string()))
        .bind(e.trace_id.clone())
        .execute(&mut *conn)
        .await?.rows_affected()
        });
        Ok(())
    }

    /// Newest first, at most `limit` (capped at [`MAX_CALL_PAGE`]).
    pub async fn list_calls(
        &self,
        project_id: Uuid,
        filter: &CallFilter,
        limit: u32,
    ) -> Result<Vec<CallEntry>, StoreError> {
        self.ensure_project(project_id).await?;
        with_db!(self, |conn| {
            let mut q = QueryBuilder::new(format!(
                "SELECT {COLUMNS} FROM call_log WHERE project_id = "
            ));
            q.push_bind(project_id.to_string());
            if let Some(t) = &filter.tool {
                q.push(" AND tool_name = ").push_bind(t.clone());
            }
            if let Some(s) = filter.status {
                q.push(" AND status = ").push_bind(s.as_str());
            }
            if let Some(o) = &filter.origin {
                q.push(" AND origin = ").push_bind(o.clone());
            }
            if let Some(t) = filter.since {
                q.push(" AND ts >= ").push_bind(t);
            }
            if let Some(t) = filter.before {
                q.push(" AND ts < ").push_bind(t);
            }
            q.push(" ORDER BY ts DESC, id LIMIT ")
                .push_bind(i64::from(limit.clamp(1, MAX_CALL_PAGE)));
            q.build_query_as::<CallRow>()
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(CallEntry::try_from)
                .collect()
        })
    }

    pub async fn get_call(&self, project_id: Uuid, id: Uuid) -> Result<CallEntry, StoreError> {
        with_db!(self, |conn| sqlx::query_as::<_, CallRow>(&format!(
            "SELECT {COLUMNS} FROM call_log WHERE project_id = $1 AND id = $2"
        ))
        .bind(project_id.to_string())
        .bind(id.to_string())
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::NotFound("call"))?
        .try_into())
    }

    /// Calls since `since`, oldest first, for the summary.
    pub async fn call_stats(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<Vec<CallStat>, StoreError> {
        self.ensure_project(project_id).await?;
        Ok(with_db!(self, |conn| sqlx::query_as::<_, CallStat>(
            "SELECT ts, tool_name, status, duration_ms FROM call_log \
             WHERE project_id = $1 AND ts >= $2 ORDER BY ts LIMIT $3",
        )
        .bind(project_id.to_string())
        .bind(since)
        .bind(i64::from(MAX_CALLS_PER_PROJECT))
        .fetch_all(&mut *conn)
        .await?))
    }

    /// Drops a project's calls older than `before`, then the oldest beyond
    /// `keep` entries. Returns how many went.
    pub async fn prune_calls(
        &self,
        project_id: Uuid,
        before: DateTime<Utc>,
        keep: u32,
    ) -> Result<u64, StoreError> {
        let pid = project_id.to_string();
        let old = with_db!(self, |conn| sqlx::query(
            "DELETE FROM call_log WHERE project_id = $1 AND ts < $2"
        )
        .bind(&pid)
        .bind(before)
        .execute(&mut *conn)
        .await?
        .rows_affected());
        let over = with_db!(self, |conn| sqlx::query(
            "DELETE FROM call_log WHERE project_id = $1 AND id NOT IN \
             (SELECT id FROM call_log WHERE project_id = $2 ORDER BY ts DESC, id LIMIT $3)",
        )
        .bind(&pid)
        .bind(&pid)
        .bind(i64::from(keep))
        .execute(&mut *conn)
        .await?
        .rows_affected());
        Ok(old + over)
    }
}

#[cfg(feature = "pg")]
impl crate::OperatorStore {
    /// Inserts call rows for any tenants in one statement (the batch
    /// writer); `tenant_id` is explicit since the operator bypasses RLS.
    pub async fn insert_calls(&self, rows: &[(TenantId, CallEntry)]) -> Result<u64, StoreError> {
        if rows.is_empty() {
            return Ok(0);
        }
        let mut q = QueryBuilder::<sqlx::Postgres>::new(format!(
            "INSERT INTO call_log (tenant_id, {COLUMNS}) "
        ));
        q.push_values(rows, |mut b, (t, e)| {
            b.push_bind(t.0.to_string())
                .push_bind(e.id.to_string())
                .push_bind(e.project_id.to_string())
                .push_bind(e.ts)
                .push_bind(e.tool_id.map(|i| i.to_string()))
                .push_bind(e.tool_name.clone())
                .push_bind(e.origin.clone())
                .push_bind(e.client.clone())
                .push_bind(to_json(&e.arguments))
                .push_bind(e.status.as_str())
                .push_bind(i64::try_from(e.duration_ms).unwrap_or(i64::MAX))
                .push_bind(i64::try_from(e.response_chars).unwrap_or(i64::MAX))
                .push_bind(e.upstream_status.map(i64::from))
                .push_bind(e.error.clone())
                .push_bind(e.approval.as_ref().map(|a| a.decision.as_str()))
                .push_bind(e.approval.as_ref().and_then(|a| a.decided_by.clone()))
                .push_bind(
                    e.approval
                        .as_ref()
                        .map(|a| i64::try_from(a.wait_ms).unwrap_or(i64::MAX)),
                )
                .push_bind(e.api_key.clone())
                .push_bind(e.parent_id.map(|i| i.to_string()))
                .push_bind(e.trace_id.clone());
        });
        Ok(q.build().execute(self.pool()).await?.rows_affected())
    }

    /// Creates the call log's monthly partitions from `now`'s month through
    /// `months_ahead` months later, and drops whole months that ended more
    /// than `retention` before `now`.
    pub async fn maintain_call_partitions(
        &self,
        now: DateTime<Utc>,
        months_ahead: u32,
        retention: Duration,
    ) -> Result<(), StoreError> {
        sqlx::query("SELECT forge_call_log_partitions($1, $2, $3)")
            .bind(now.date_naive())
            .bind(
                i32::try_from(months_ahead)
                    .unwrap_or(i32::MAX)
                    .saturating_add(1),
            )
            .bind(now - retention)
            .execute(self.pool())
            .await?;
        Ok(())
    }
}
