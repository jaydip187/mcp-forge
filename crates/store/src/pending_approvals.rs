//! Tool calls waiting for a person's approval (hosted mode). Any server can
//! take the answer; only the one holding the call runs it.

use std::time::Duration;

use chrono::{DateTime, Utc};
use forge_core::ApprovalDecision;
use serde_json::Value;
use uuid::Uuid;

use crate::{from_json, parse_id, to_json, OperatorStore, StoreError, TenantStore};

/// Calls one tenant can have waiting at once.
pub const MAX_PENDING_APPROVALS: i64 = 100;

/// Still waiting: unanswered, in time, and its server renewed it lately.
const WAITING: &str = "a.decision IS NULL AND a.expires_at > now() \
                       AND a.renewed_at > now() - interval '15 seconds'";

/// A call to hold until someone answers.
#[derive(Debug, Clone)]
pub struct NewPendingApproval {
    pub id: Uuid,
    pub project_id: Uuid,
    pub tool_id: Uuid,
    pub tool_name: String,
    /// MCP client as `name version`, when known.
    pub client: Option<String>,
    /// Who the call acts for: an email, a login, or an access key's name.
    pub asked_by: String,
    /// The signed-in person whose call it is; they may answer it.
    pub identity: Option<Uuid>,
    /// As the call log records them, never the real values; forgotten once
    /// the call ends.
    pub arguments: Value,
    pub asked_client: bool,
    pub timeout: Duration,
}

/// A waiting call, as listed for the people who may answer it.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitingApproval {
    pub id: Uuid,
    pub project_id: Uuid,
    pub project_slug: String,
    pub project_name: String,
    pub tool_id: Uuid,
    pub tool_name: String,
    pub client: Option<String>,
    pub asked_by: String,
    pub identity: Option<Uuid>,
    pub arguments: Value,
    pub asked_client: bool,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// Until `expires_at`, by the database's clock.
    pub seconds_left: i64,
}

/// How a call ended, and who decided it.
pub type ApprovalAnswer = (ApprovalDecision, Option<String>);

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    project_id: String,
    project_slug: String,
    project_name: String,
    tool_id: String,
    tool_name: String,
    client: Option<String>,
    asked_by: String,
    identity_id: Option<String>,
    arguments: String,
    asked_client: bool,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    seconds_left: i64,
}

impl TryFrom<Row> for WaitingApproval {
    type Error = StoreError;

    fn try_from(r: Row) -> Result<Self, StoreError> {
        Ok(Self {
            id: parse_id(&r.id)?,
            project_id: parse_id(&r.project_id)?,
            project_slug: r.project_slug,
            project_name: r.project_name,
            tool_id: parse_id(&r.tool_id)?,
            tool_name: r.tool_name,
            client: r.client,
            asked_by: r.asked_by,
            identity: r.identity_id.as_deref().map(parse_id).transpose()?,
            arguments: from_json(&r.arguments, "approval arguments")?,
            asked_client: r.asked_client,
            created_at: r.created_at,
            expires_at: r.expires_at,
            seconds_left: r.seconds_left,
        })
    }
}

fn select(filter: &str) -> String {
    format!(
        "SELECT a.id, a.project_id, p.slug AS project_slug, p.name AS project_name, a.tool_id, \
         a.tool_name, a.client, a.asked_by, a.identity_id, a.arguments, a.asked_client, \
         a.created_at, a.expires_at, \
         CEIL(EXTRACT(EPOCH FROM a.expires_at - now()))::bigint AS seconds_left \
         FROM pending_approvals a JOIN projects p ON p.id = a.project_id \
         WHERE {WAITING} AND {filter} ORDER BY a.created_at, a.id"
    )
}

type AnswerRow = (Option<String>, Option<String>);

fn answer((decision, by): AnswerRow) -> Result<Option<ApprovalAnswer>, StoreError> {
    decision
        .map(|d| {
            ApprovalDecision::parse(&d)
                .map(|d| (d, by))
                .ok_or_else(|| StoreError::Corrupt(format!("approval decision {d:?}")))
        })
        .transpose()
}

const GONE: StoreError = StoreError::NotFound("pending approval");

impl TenantStore {
    /// Lists a call as waiting. `Conflict` when the tenant already has
    /// [`MAX_PENDING_APPROVALS`].
    pub async fn open_approval(&self, c: &NewPendingApproval) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        // One at a time per tenant, so the count below holds.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('approvals:' || $1))")
            .bind(self.tenant.0.to_string())
            .execute(&mut *tx)
            .await?;
        let waiting: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM pending_approvals a WHERE {WAITING}"
        ))
        .fetch_one(&mut *tx)
        .await?;
        if waiting >= MAX_PENDING_APPROVALS {
            return Err(StoreError::Conflict(format!(
                "{MAX_PENDING_APPROVALS} calls are already waiting for approval in this workspace"
            )));
        }
        // From `projects`, which row-level security limits to this tenant.
        let n = sqlx::query(
            "INSERT INTO pending_approvals (id, project_id, tool_id, tool_name, client, asked_by, \
             identity_id, arguments, asked_client, created_at, expires_at, renewed_at) \
             SELECT $1, p.id, $3, $4, $5, $6, $7, $8, $9, t.at, \
                    t.at + $10 * interval '1 second', t.at \
             FROM projects p, (SELECT clock_timestamp() AS at) t WHERE p.id = $2",
        )
        .bind(c.id.to_string())
        .bind(c.project_id.to_string())
        .bind(c.tool_id.to_string())
        .bind(&c.tool_name)
        .bind(&c.client)
        .bind(&c.asked_by)
        .bind(c.identity.map(|i| i.to_string()))
        .bind(to_json(&c.arguments))
        .bind(c.asked_client)
        .bind(c.timeout.as_secs_f64())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound("project"));
        }
        tx.commit().await?;
        Ok(())
    }

    /// The holding server's look for an answer; `renew` also says it still
    /// holds the call. `NotFound` once the call is gone (project deleted).
    pub async fn poll_approval(
        &self,
        id: Uuid,
        renew: bool,
    ) -> Result<Option<ApprovalAnswer>, StoreError> {
        let q = if renew {
            "UPDATE pending_approvals SET renewed_at = now() WHERE id = $1 \
             RETURNING decision, decided_by"
        } else {
            "SELECT decision, decided_by FROM pending_approvals WHERE id = $1"
        };
        let mut tx = self.pg_tx().await?;
        let row: Option<AnswerRow> = sqlx::query_as(q)
            .bind(id.to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        answer(row.ok_or(GONE)?)
    }

    /// A person's answer. `false` if the call isn't waiting any more.
    pub async fn decide_approval(
        &self,
        id: Uuid,
        decision: ApprovalDecision,
        by: &str,
    ) -> Result<bool, StoreError> {
        let mut tx = self.pg_tx().await?;
        let n = sqlx::query(&format!(
            "UPDATE pending_approvals a SET decision = $2, decided_by = $3, ended_at = now(), \
             arguments = '{{}}' WHERE a.id = $1 AND {WAITING}"
        ))
        .bind(id.to_string())
        .bind(decision.as_str())
        .bind(by)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(n == 1)
    }

    /// The holding server ends the wait (timeout, disconnect, or the
    /// client's own prompt). Returns the answer that stands, which is a
    /// person's if they were first.
    pub async fn end_approval(
        &self,
        id: Uuid,
        decision: ApprovalDecision,
        by: Option<&str>,
    ) -> Result<ApprovalAnswer, StoreError> {
        let mut tx = self.pg_tx().await?;
        sqlx::query(
            "UPDATE pending_approvals SET decision = $2, decided_by = $3, ended_at = now(), \
             arguments = '{}' WHERE id = $1 AND decision IS NULL",
        )
        .bind(id.to_string())
        .bind(decision.as_str())
        .bind(by)
        .execute(&mut *tx)
        .await?;
        let row: Option<AnswerRow> =
            sqlx::query_as("SELECT decision, decided_by FROM pending_approvals WHERE id = $1")
                .bind(id.to_string())
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        answer(row.ok_or(GONE)?)?.ok_or(GONE)
    }

    /// Waiting calls, oldest first: one person's own, or all.
    pub async fn list_approvals(
        &self,
        identity: Option<Uuid>,
    ) -> Result<Vec<WaitingApproval>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let rows: Vec<Row> = sqlx::query_as(&select("($1::text IS NULL OR a.identity_id = $1)"))
            .bind(identity.map(|i| i.to_string()))
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        rows.into_iter().map(WaitingApproval::try_from).collect()
    }

    /// A call that is still waiting.
    pub async fn get_approval(&self, id: Uuid) -> Result<WaitingApproval, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row: Option<Row> = sqlx::query_as(&select("a.id = $1"))
            .bind(id.to_string())
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.ok_or(GONE)?.try_into()
    }
}

impl OperatorStore {
    /// Deletes calls that ended (or expired unattended) before `before`, and
    /// forgets the arguments of any other its server left behind.
    pub async fn delete_ended_approvals(&self, before: DateTime<Utc>) -> Result<u64, StoreError> {
        sqlx::query(
            "UPDATE pending_approvals SET arguments = '{}' \
             WHERE expires_at < now() AND arguments <> '{}'",
        )
        .execute(self.pool())
        .await?;
        Ok(
            sqlx::query("DELETE FROM pending_approvals WHERE COALESCE(ended_at, expires_at) < $1")
                .bind(before)
                .execute(self.pool())
                .await?
                .rows_affected(),
        )
    }
}
