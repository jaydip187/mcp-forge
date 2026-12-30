//! The pooled executor that runs SQL tools.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use forge_core::{
    check_args, AuditOutcome, DbConnection, Driver, Lru, SecretResolver, SqlMode, SqlSpec,
    ValidationErrors, PATTERN_ARG, SQL_ARG, TABLE_ARG,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::{
    error::Redactor, error::SqlError, explore, guard, outcome::AuditDraft, outcome::SqlOutcome,
    outcome::SqlRun, outcome::WriteInfo, outcome::DRY_RUN_ARG, policy::apply_masks,
    policy::binds_for, policy::check_agent_sql, policy::check_files, policy::check_table_access,
    policy::finish, policy::gate, policy::tool_input, pool::build_pool, pool::probe,
    pool::ConnectionReport, run_read_only, session, Bind, DbPool, Limits, RawResult,
    StatementClass, WriteOptions,
};

/// Cached pools: (connection, writable) → (settings fingerprint, pool).
type PoolMap = Lru<(Uuid, bool), (u64, DbPool)>;

/// Most pools kept open at once; the least recently used goes first.
pub const MAX_POOLS: usize = 64;

/// Runs SQL tools. Keeps one small pool per connection, rebuilt when the
/// connection's settings or DSN change.
#[derive(Clone)]
pub struct SqlExecutor {
    secrets: Arc<dyn SecretResolver>,
    /// Keyed by connection and whether the pool may write (SQLite opens the
    /// file differently for writes).
    pools: Arc<Mutex<PoolMap>>,
    /// Drivers this executor refuses (hosted mode: file databases).
    forbidden: Arc<[Driver]>,
    /// Checks the hosts a connection reaches before it is used (hosted
    /// mode refuses private addresses).
    host_check: Option<forge_core::HostCheck>,
}

impl SqlExecutor {
    pub fn new(secrets: Arc<dyn SecretResolver>) -> Self {
        Self::with_capacity(secrets, MAX_POOLS)
    }

    /// An executor that keeps at most `cap` pools open.
    pub fn with_capacity(secrets: Arc<dyn SecretResolver>, cap: usize) -> Self {
        Self {
            secrets,
            pools: Arc::new(Mutex::new(Lru::new(cap))),
            forbidden: Arc::new([]),
            host_check: None,
        }
    }

    /// Refuses connections with these drivers before anything is resolved
    /// or opened.
    pub fn with_forbidden_drivers(mut self, drivers: &[Driver]) -> Self {
        self.forbidden = drivers.into();
        self
    }

    /// Checks every connection's hosts with `check` before using it.
    pub fn with_host_check(mut self, check: forge_core::HostCheck) -> Self {
        self.host_check = Some(check);
        self
    }

    /// How many pools are cached (for tests).
    pub fn cached_pools(&self) -> usize {
        self.pools.lock().expect("pool map poisoned").len()
    }

    /// The connection string; sets `hidden` when it isn't the caller's to know.
    async fn resolve_dsn(
        &self,
        conn: &DbConnection,
        hidden: &AtomicBool,
    ) -> Result<String, SqlError> {
        if self.forbidden.contains(&conn.driver) {
            return Err(SqlError::Config(
                "this database driver isn't available in hosted mode".into(),
            ));
        }
        let ctx = forge_core::SecretCtx {
            project_id: conn.project_id,
        };
        let (dsn, hides) = self.secrets.resolve_hiding(&ctx, &conn.dsn_ref).await;
        hidden.store(hides, Ordering::Relaxed);
        let dsn =
            dsn.map_err(|e| SqlError::Config(format!("connection string unavailable: {e}")))?;
        if let Some(check) = &self.host_check {
            async {
                check(dsn_hosts(conn.driver, &dsn)?)
                    .await
                    .map_err(SqlError::Config)
            }
            .await
            .map_err(|e| e.redact(&Redactor::new(&dsn)))?;
        }
        Ok(dsn)
    }

    async fn pool(
        &self,
        conn: &DbConnection,
        dsn: &str,
        writable: bool,
    ) -> Result<DbPool, SqlError> {
        // DuckDB keeps one handle per file for reads and writes alike.
        let writable = writable && conn.driver != Driver::Duckdb;
        let mut h = DefaultHasher::new();
        (conn.driver, dsn, conn.timeout_ms).hash(&mut h);
        // Baked into a DuckDB handle when it opens.
        (
            conn.access_mode == forge_core::AccessMode::ReadOnly,
            &conn.file_allowlist,
        )
            .hash(&mut h);
        let key = h.finish();
        let stale = {
            let mut pools = self.pools.lock().expect("pool map poisoned");
            match pools.get(&(conn.id, writable)) {
                Some((k, p)) if *k == key => return Ok(p.clone()),
                Some((_, p)) => Some(p.clone()),
                None => None,
            }
        };
        if let Some(old) = stale {
            old.close().await;
        }
        let pool = build_pool(conn, dsn, writable)?;
        let evicted = self
            .pools
            .lock()
            .expect("pool map poisoned")
            .insert((conn.id, writable), (key, pool.clone()));
        // Dropped, not closed: a query may still hold a clone it hasn't used
        // yet, and closing would fail it. The connections go when the last
        // clone does.
        drop(evicted);
        Ok(pool)
    }

    /// The (cached) pool for a connection, opened with the read-only
    /// connection settings. Queries on it should still go through
    /// [`run_read_only`]; tests use it to exercise that layer alone.
    pub async fn pool_for(&self, conn: &DbConnection) -> Result<DbPool, SqlError> {
        let dsn = self.resolve_dsn(conn, &AtomicBool::new(false)).await?;
        self.pool(conn, &dsn, false)
            .await
            .map_err(|e| e.redact(&Redactor::new(&dsn)))
    }

    /// Drops the cached pool of a deleted or edited connection.
    pub async fn forget(&self, connection_id: Uuid) {
        let old: Vec<DbPool> = {
            let mut pools = self.pools.lock().expect("pool map poisoned");
            [false, true]
                .iter()
                .filter_map(|w| pools.remove(&(connection_id, *w)))
                .map(|(_, p)| p)
                .collect()
        };
        for p in old {
            p.close().await;
        }
    }

    /// Runs `sql` read-only on the connection's pool, with its limits.
    /// Errors are redacted; timeouts report the connection's limit.
    async fn execute(
        &self,
        conn: &DbConnection,
        sql: &str,
        binds: &[Bind],
        row_limit: u32,
        hidden: &AtomicBool,
    ) -> Result<RawResult, SqlError> {
        let dsn = self.resolve_dsn(conn, hidden).await?;
        let redactor = Redactor::new(&dsn);
        let limits = Limits {
            row_limit,
            timeout_ms: conn.timeout_ms,
        };
        async {
            let pool = self.pool(conn, &dsn, false).await?;
            run_read_only(&pool, sql, binds, limits).await
        }
        .await
        .map_err(|e| match e {
            SqlError::Timeout(_) => SqlError::Timeout(conn.timeout_ms),
            other => other.redact(&redactor),
        })
    }

    /// Runs a write in a read-write transaction and builds its audit record.
    async fn write(
        &self,
        conn: &DbConnection,
        sql: String,
        binds: Vec<Bind>,
        checked: &guard::CheckedQuery,
        dry_run: bool,
        hidden: &AtomicBool,
    ) -> SqlRun {
        if dry_run && conn.driver == Driver::Mysql && checked.class == StatementClass::Ddl {
            return SqlRun {
                result: Err(SqlError::Rejected(
                    "MySQL commits schema changes immediately, so dry_run isn't possible for them"
                        .into(),
                )),
                audit: None,
                hidden: false,
            };
        }
        let params: Vec<Value> = binds.iter().map(Bind::to_json).collect();
        let limits = Limits {
            row_limit: conn.row_limit,
            timeout_ms: conn.timeout_ms,
        };
        let opts = WriteOptions {
            max_affected: conn.max_affected_rows,
            dry_run,
            returning: checked.returning,
        };
        let result = async {
            let dsn = self.resolve_dsn(conn, hidden).await?;
            let redactor = Redactor::new(&dsn);
            async {
                let pool = self.pool(conn, &dsn, true).await?;
                session::run_write(&pool, &sql, &binds, limits, opts).await
            }
            .await
            .map_err(|e| match e {
                SqlError::Timeout(_) => SqlError::Timeout(conn.timeout_ms),
                other => other.redact(&redactor),
            })
        }
        .await;
        let mut audit = AuditDraft {
            sql: sql.clone(),
            params: params.clone(),
            class: checked.class,
            rows_affected: None,
            outcome: AuditOutcome::Failed,
            error: None,
        };
        let result = match result {
            Ok(w) => {
                audit.rows_affected = Some(w.affected);
                audit.outcome = if w.committed {
                    AuditOutcome::Committed
                } else {
                    AuditOutcome::DryRun
                };
                let mut rows = w.rows;
                let masked_columns =
                    apply_masks(&conn.column_masks, &checked.tables, &w.columns, &mut rows);
                Ok(SqlOutcome {
                    sql,
                    params,
                    columns: w.columns,
                    rows,
                    truncated: w.truncated,
                    masked_columns,
                    elapsed_ms: 0,
                    write: Some(WriteInfo {
                        class: checked.class.as_str().into(),
                        affected_rows: w.affected,
                        committed: w.committed,
                        dry_run,
                    }),
                })
            }
            Err(e) => {
                if let SqlError::TooManyRows { affected, .. } = &e {
                    audit.rows_affected = Some(*affected);
                    audit.outcome = AuditOutcome::RolledBack;
                }
                audit.error = Some(e.to_string());
                Err(e)
            }
        };
        SqlRun {
            result,
            audit: Some(audit),
            hidden: false,
        }
    }

    /// Runs a SQL tool with the agent's arguments and returns only the
    /// result (see [`SqlExecutor::run`] for the audit record).
    pub async fn run_query(
        &self,
        conn: &DbConnection,
        spec: &SqlSpec,
        args: &Map<String, Value>,
    ) -> Result<SqlOutcome, SqlError> {
        self.run(conn, spec, args).await.result
    }

    /// Runs a SQL tool: a saved query (read or write) or an exploration
    /// tool. Writes come back with an audit record, even when they fail.
    pub async fn run(
        &self,
        conn: &DbConnection,
        spec: &SqlSpec,
        args: &Map<String, Value>,
    ) -> SqlRun {
        self.run_with(conn, spec, args, &Map::new()).await
    }

    /// [`run`](Self::run) plus `server`: values the server fills in for
    /// params with a `source` (the tenant ID). The agent's arguments are
    /// checked on their own, so an agent can't pass these; then `server`
    /// is added on top.
    pub async fn run_with(
        &self,
        conn: &DbConnection,
        spec: &SqlSpec,
        args: &Map<String, Value>,
        server: &Map<String, Value>,
    ) -> SqlRun {
        let started = Instant::now();
        let hidden = AtomicBool::new(false);
        let mut run = match self.dispatch(conn, spec, args, server, &hidden).await {
            Ok(r) => r,
            Err(e) => SqlRun {
                result: Err(e),
                audit: None,
                hidden: false,
            },
        };
        if let Ok(o) = &mut run.result {
            o.elapsed_ms = started.elapsed().as_millis() as u64;
        }
        run.hidden = hidden.into_inner();
        run
    }

    async fn dispatch(
        &self,
        conn: &DbConnection,
        spec: &SqlSpec,
        args: &Map<String, Value>,
        server: &Map<String, Value>,
        hidden: &AtomicBool,
    ) -> Result<SqlRun, SqlError> {
        let derived = tool_input(spec, conn);
        check_args(&derived.bindings, &derived.schema, args).map_err(SqlError::InvalidArgs)?;
        let merged;
        let args = if server.is_empty() {
            args
        } else {
            let mut m = args.clone();
            m.extend(server.clone());
            merged = m;
            &merged
        };
        let dry_run = args
            .get(DRY_RUN_ARG)
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let read = |o: SqlOutcome| SqlRun {
            result: Ok(o),
            audit: None,
            hidden: false,
        };
        Ok(match &spec.mode {
            SqlMode::Query { sql, .. } => {
                let bound =
                    guard::bind_placeholders(sql, conn.driver).map_err(SqlError::Rejected)?;
                let checked =
                    guard::check_statement(&bound.sql, conn.driver).map_err(SqlError::Rejected)?;
                gate(&checked, conn.access_mode, conn.allow_ddl, false)
                    .map_err(SqlError::Rejected)?;
                // The allowed folders may have changed since the tool was saved.
                check_files(conn.driver, &conn.file_allowlist, &checked)
                    .map_err(SqlError::Rejected)?;
                let binds = binds_for(spec, &bound.binds, args)?;
                if checked.class != StatementClass::Read {
                    return Ok(self
                        .write(conn, bound.sql, binds, &checked, dry_run, hidden)
                        .await);
                }
                let raw = self
                    .execute(conn, &bound.sql, &binds, conn.row_limit, hidden)
                    .await?;
                read(finish(conn, bound.sql, &binds, &checked.tables, raw))
            }
            SqlMode::RunSql => {
                let sql = text(SQL_ARG).ok_or_else(|| {
                    SqlError::InvalidArgs(ValidationErrors::single(SQL_ARG, "must not be empty"))
                })?;
                let checked = check_agent_sql(conn, sql)?;
                if checked.class != StatementClass::Read {
                    return Ok(self
                        .write(conn, sql.to_owned(), Vec::new(), &checked, dry_run, hidden)
                        .await);
                }
                let raw = self.execute(conn, sql, &[], conn.row_limit, hidden).await?;
                read(finish(conn, sql.to_owned(), &[], &checked.tables, raw))
            }
            SqlMode::ListTables => {
                let sql = explore::list_tables_sql(conn.driver);
                let raw = self
                    .execute(conn, sql, &[], explore::MAX_ROWS, hidden)
                    .await?;
                read(explore::list_tables(conn, sql, raw, text(PATTERN_ARG)))
            }
            SqlMode::DescribeTable => {
                let table = text(TABLE_ARG).ok_or_else(|| {
                    SqlError::InvalidArgs(ValidationErrors::single(TABLE_ARG, "must not be empty"))
                })?;
                check_table_access(conn, table)?;
                let (sql, binds) = explore::describe_table_sql(conn.driver, table);
                let raw = self
                    .execute(conn, &sql, &binds, explore::MAX_ROWS, hidden)
                    .await?;
                read(explore::describe_table(conn, table, sql, &binds, raw)?)
            }
        })
    }

    /// Connects, reads the server version and checks whether the role can
    /// write. Never fails: problems are reported in the result.
    pub async fn test_connection(&self, conn: &DbConnection) -> ConnectionReport {
        let started = Instant::now();
        let mut report = match self.resolve_dsn(conn, &AtomicBool::new(false)).await {
            Err(e) => ConnectionReport {
                error: Some(e.to_string()),
                ..Default::default()
            },
            Ok(dsn) => {
                let redactor = Redactor::new(&dsn);
                let probe = async {
                    let pool = self.pool(conn, &dsn, false).await?;
                    let budget = Duration::from_millis(u64::from(conn.timeout_ms));
                    match tokio::time::timeout(budget + Duration::from_secs(2), probe(&pool, &dsn))
                        .await
                    {
                        Ok(r) => r,
                        Err(_) => Err(SqlError::Timeout(conn.timeout_ms)),
                    }
                };
                match probe.await {
                    Ok(r) => r,
                    Err(e) => ConnectionReport {
                        error: Some(e.redact(&redactor).to_string()),
                        ..Default::default()
                    },
                }
            }
        };
        report.ok = report.error.is_none();
        if report.can_write == Some(true) {
            report.warnings.push(
                "This connection can modify data. This server still blocks writes (read-only \
                 session, statement check, function denylist), but a SELECT-only role is \
                 recommended."
                    .into(),
            );
        }
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        report
    }
}

/// The hosts `dsn` connects to.
fn dsn_hosts(driver: Driver, dsn: &str) -> Result<Vec<String>, SqlError> {
    let unknown = || {
        SqlError::Config(
            "destination not allowed: can't tell which host this connection string reaches".into(),
        )
    };
    if driver == Driver::Mssql {
        let addr = crate::mssql::parse_dsn(dsn)?.get_addr();
        let host = match addr.rsplit_once(':') {
            Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => h,
            _ => addr.as_str(),
        };
        return Ok(vec![host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase()]);
    }
    forge_core::dsn_url_hosts(dsn).ok_or_else(unknown)
}
