//! Database connections and SQL tools: curated read-only queries and the
//! opt-in exploration tools (`list_tables`, `describe_table`, `run_sql`).

use std::collections::HashSet;
use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::schema::{ArgBinding, ArgTarget, DerivedInput};
use crate::secret::SecretRef;
use crate::validate::{is_valid_name, ValidationErrors, MAX_NAME_LEN};

pub const DEFAULT_ROW_LIMIT: u32 = 100;
pub const MAX_ROW_LIMIT: u32 = 10_000;
pub const DEFAULT_SQL_TIMEOUT_MS: u32 = 10_000;
pub const MIN_SQL_TIMEOUT_MS: u32 = 100;
pub const MAX_SQL_TIMEOUT_MS: u32 = 300_000;
pub const DEFAULT_MAX_AFFECTED_ROWS: u32 = 100;
pub const MAX_SQL_LEN: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Driver {
    Sqlite,
    Postgres,
    Mysql,
    Duckdb,
    /// Microsoft SQL Server (and Azure SQL).
    Mssql,
    Clickhouse,
    Mongodb,
    Redis,
    Dynamodb,
    Elasticsearch,
}

impl Driver {
    pub fn as_str(self) -> &'static str {
        match self {
            Driver::Sqlite => "sqlite",
            Driver::Postgres => "postgres",
            Driver::Mysql => "mysql",
            Driver::Duckdb => "duckdb",
            Driver::Mssql => "mssql",
            Driver::Clickhouse => "clickhouse",
            Driver::Mongodb => "mongodb",
            Driver::Redis => "redis",
            Driver::Dynamodb => "dynamodb",
            Driver::Elasticsearch => "elasticsearch",
        }
    }

    /// SQL databases run SQL tools; the others run NoSQL tools.
    pub fn is_sql(self) -> bool {
        !matches!(
            self,
            Driver::Mongodb | Driver::Redis | Driver::Dynamodb | Driver::Elasticsearch
        )
    }

    /// Whether saved queries may write through this driver. ClickHouse has
    /// no transactions, so the affected-rows cap and dry runs can't work.
    pub fn supports_writes(self) -> bool {
        self != Driver::Clickhouse
    }
}

/// What agents may do through a connection:
/// - `ReadOnly`: every tool only reads.
/// - `CuratedWrite`: saved queries may also write (INSERT/UPDATE/DELETE, and
///   DDL with `allow_ddl`); agent-written `run_sql` stays read-only.
/// - `FullAccess`: `run_sql` may write too.
///
/// Admin statements (GRANT, SET, COPY, …) are never allowed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    #[default]
    ReadOnly,
    CuratedWrite,
    FullAccess,
}

/// A column whose values are replaced in results: `users.password_hash`,
/// `public.users.email` or `*.email` (any table). Matching ignores case.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ColumnMask {
    /// Table name (optionally schema-qualified), or `*`.
    pub table: String,
    pub column: String,
}

impl ColumnMask {
    pub fn parse(s: &str) -> Result<Self, String> {
        let ok = |p: &str| {
            !p.is_empty()
                && p.len() <= 128
                && p.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'))
        };
        let (table, column) = s
            .rsplit_once('.')
            .ok_or("must look like `table.column` or `*.column`")?;
        if column.is_empty() || column.contains('.') || !ok(column) {
            return Err("column must be a plain column name".into());
        }
        if table != "*" && !ok(table) {
            return Err("table must be a table name (optionally `schema.table`) or `*`".into());
        }
        Ok(Self {
            table: table.to_owned(),
            column: column.to_owned(),
        })
    }

    /// Whether this mask covers `column` of a query that reads `tables`
    /// (names as written in the query, possibly schema-qualified).
    pub fn applies(&self, column: &str, tables: &[String]) -> bool {
        if !self.column.eq_ignore_ascii_case(column) {
            return false;
        }
        if self.table == "*" {
            return true;
        }
        let want = self.table.to_lowercase();
        tables.iter().any(|t| {
            let t = t.to_lowercase();
            // `users` matches `public.users` and vice versa.
            t == want
                || t.rsplit('.').next() == Some(want.as_str())
                || want.rsplit('.').next() == Some(t.as_str())
        })
    }
}

impl TryFrom<String> for ColumnMask {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Self::parse(&s)
    }
}

impl From<ColumnMask> for String {
    fn from(m: ColumnMask) -> Self {
        m.to_string()
    }
}

impl fmt::Display for ColumnMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.table, self.column)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DbConnection {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub driver: Driver,
    /// Reference to the connection string (`env:`/`keyring:`), never the DSN itself.
    pub dsn_ref: SecretRef,
    pub access_mode: AccessMode,
    pub row_limit: u32,
    pub timeout_ms: u32,
    pub max_affected_rows: u32,
    pub allow_ddl: bool,
    pub table_allowlist: Vec<String>,
    pub column_masks: Vec<ColumnMask>,
    /// DuckDB: folders whose files queries may read (`read_csv`, …).
    #[serde(default)]
    pub file_allowlist: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Create/replace payload for a connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DbConnectionInput {
    pub name: String,
    pub driver: Driver,
    pub dsn_ref: SecretRef,
    #[serde(default)]
    pub access_mode: AccessMode,
    #[serde(default = "default_row_limit")]
    pub row_limit: u32,
    #[serde(default = "default_sql_timeout")]
    pub timeout_ms: u32,
    #[serde(default = "default_max_affected")]
    pub max_affected_rows: u32,
    #[serde(default)]
    pub allow_ddl: bool,
    #[serde(default)]
    pub table_allowlist: Vec<String>,
    #[serde(default)]
    pub column_masks: Vec<ColumnMask>,
    #[serde(default)]
    pub file_allowlist: Vec<String>,
}

fn default_row_limit() -> u32 {
    DEFAULT_ROW_LIMIT
}
fn default_sql_timeout() -> u32 {
    DEFAULT_SQL_TIMEOUT_MS
}
fn default_max_affected() -> u32 {
    DEFAULT_MAX_AFFECTED_ROWS
}

impl DbConnection {
    pub fn input(&self) -> DbConnectionInput {
        DbConnectionInput {
            name: self.name.clone(),
            driver: self.driver,
            dsn_ref: self.dsn_ref.clone(),
            access_mode: self.access_mode,
            row_limit: self.row_limit,
            timeout_ms: self.timeout_ms,
            max_affected_rows: self.max_affected_rows,
            allow_ddl: self.allow_ddl,
            table_allowlist: self.table_allowlist.clone(),
            column_masks: self.column_masks.clone(),
            file_allowlist: self.file_allowlist.clone(),
        }
    }
}

impl DbConnectionInput {
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errs = ValidationErrors::default();
        if !is_valid_name(&self.name) {
            errs.push(
                "name",
                format!("must be 1–{MAX_NAME_LEN} characters of a-z, A-Z, 0-9, _ or -"),
            );
        }
        if !self.driver.supports_writes() && self.access_mode != AccessMode::ReadOnly {
            errs.push(
                "access_mode",
                "ClickHouse connections are read-only: it has no transactions to undo a write",
            );
        }
        if self.allow_ddl && !self.driver.is_sql() {
            errs.push("allow_ddl", "schema changes only apply to SQL databases");
        }
        if self.allow_ddl && self.access_mode == AccessMode::ReadOnly {
            errs.push("allow_ddl", "DDL needs curated_write or full_access access");
        }
        if !(1..=MAX_ROW_LIMIT).contains(&self.row_limit) {
            errs.push(
                "row_limit",
                format!("must be between 1 and {MAX_ROW_LIMIT}"),
            );
        }
        if !(MIN_SQL_TIMEOUT_MS..=MAX_SQL_TIMEOUT_MS).contains(&self.timeout_ms) {
            errs.push(
                "timeout_ms",
                format!("must be between {MIN_SQL_TIMEOUT_MS} and {MAX_SQL_TIMEOUT_MS}"),
            );
        }
        if !(1..=1_000_000).contains(&self.max_affected_rows) {
            errs.push("max_affected_rows", "must be between 1 and 1000000");
        }
        if self.table_allowlist.len() > 500 {
            errs.push("table_allowlist", "at most 500 entries");
        }
        for (i, t) in self.table_allowlist.iter().enumerate() {
            // NoSQL names: collections, Redis key patterns (`user:*`), index patterns.
            let ok = if self.driver.is_sql() {
                !t.is_empty()
                    && t.len() <= 128
                    && t.chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '*'))
            } else {
                !t.is_empty()
                    && t.len() <= 256
                    && !t
                        .chars()
                        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | ','))
            };
            if !ok {
                errs.push(
                    format!("table_allowlist[{i}]"),
                    "must be a table name (optionally `schema.table`)",
                );
            }
        }
        if self.column_masks.len() > 200 {
            errs.push("column_masks", "at most 200 entries");
        }
        if self.driver != Driver::Duckdb && !self.file_allowlist.is_empty() {
            errs.push("file_allowlist", "only DuckDB connections read files");
        }
        if self.file_allowlist.len() > 20 {
            errs.push("file_allowlist", "at most 20 folders");
        }
        for (i, f) in self.file_allowlist.iter().enumerate() {
            if let Err(why) = check_folder(f) {
                errs.push(format!("file_allowlist[{i}]"), why);
            }
        }
        errs.into_result()
    }
}

/// An allowed folder: an absolute path without `..`, globs or quotes.
fn check_folder(f: &str) -> Result<(), &'static str> {
    let p = std::path::Path::new(f);
    let windows_abs =
        f.len() > 2 && f.as_bytes()[1] == b':' && matches!(f.as_bytes()[2], b'\\' | b'/');
    if f.is_empty() || f.len() > 1024 {
        return Err("must be a folder path");
    }
    if !(p.is_absolute() || f.starts_with('/') || windows_abs) {
        return Err("must be an absolute path");
    }
    if f.chars()
        .any(|c| matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | '\'' | '"' | '\0'))
        || f.split(['/', '\\']).any(|part| part == "..")
    {
        return Err("must be a plain folder path, without `..`, wildcards or quotes");
    }
    if f.contains("://") {
        return Err("must be a local folder, not a URL");
    }
    Ok(())
}

/// A tool that runs SQL against a [`DbConnection`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SqlSpec {
    pub connection_id: Uuid,
    pub mode: SqlMode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SqlMode {
    /// A fixed, read-only statement. `:name` placeholders are bound to
    /// `params`, never interpolated.
    Query {
        sql: String,
        #[serde(default)]
        params: Vec<SqlParam>,
    },
    /// Lists tables and views the connection may read (allowlist applies).
    ListTables,
    /// Columns, types, nullability and primary key of one allowed table.
    DescribeTable,
    /// Runs one agent-written read-only query against allowed tables.
    RunSql,
}

impl SqlMode {
    /// Snake-case name, as in the serialized `type` tag.
    pub fn as_str(&self) -> &'static str {
        match self {
            SqlMode::Query { .. } => "query",
            SqlMode::ListTables => "list_tables",
            SqlMode::DescribeTable => "describe_table",
            SqlMode::RunSql => "run_sql",
        }
    }
}

/// Argument names of the exploration tools.
pub const PATTERN_ARG: &str = "pattern";
pub const TABLE_ARG: &str = "table";
pub const SQL_ARG: &str = "sql";

/// Scalar JSON types a SQL param can have; values are bound with the matching
/// database type.
pub const SQL_PARAM_TYPES: [&str; 4] = ["string", "integer", "number", "boolean"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SqlParam {
    /// Placeholder name: `:name` in the SQL.
    pub name: String,
    /// JSON Schema; `type` must be one of [`SQL_PARAM_TYPES`].
    #[serde(default = "default_sql_param_schema")]
    pub schema: Value,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub description: Option<String>,
    /// Filled in by the server instead of the agent: the param is left out of
    /// the tool's arguments, so the agent can neither see nor set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ParamSource>,
}

/// Where the server takes a param's value from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamSource {
    /// The tenant's ID in the operator's own system (hosted mode; the
    /// tenant's `external_ref`). Lets one shared database serve every tenant
    /// with each tenant's tools pinned to its own rows.
    TenantId,
}

/// Server-filled values for `params` that have a `source`, typed as each
/// param declares. `tenant_id` is the calling tenant's ID, if it has one.
/// Err is a message for the operator or tenant admin.
pub fn sourced_values(
    params: &[SqlParam],
    tenant_id: Option<&str>,
) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for p in params {
        let Some(ParamSource::TenantId) = p.source else {
            continue;
        };
        let id = tenant_id.ok_or_else(|| {
            format!(
                "`{}` is filled from the tenant ID, but this tenant has none; \
                 set it on the tenant in the operator console",
                p.name
            )
        })?;
        let bad = |ty: &str| format!("the tenant ID `{id}` is not a valid {ty} for `{}`", p.name);
        let v = match p.json_type() {
            "integer" => Value::from(id.trim().parse::<i64>().map_err(|_| bad("integer"))?),
            "number" => json!(id.trim().parse::<f64>().map_err(|_| bad("number"))?),
            "boolean" => {
                return Err(format!(
                    "`{}` can't be filled from the tenant ID: it's a boolean",
                    p.name
                ))
            }
            _ => Value::String(id.to_owned()),
        };
        out.insert(p.name.clone(), v);
    }
    Ok(out)
}

/// Checks a `source` param: only string, integer or number types.
pub(crate) fn validate_source(
    p: &SqlParam,
    at: &dyn Fn(&str) -> String,
    errs: &mut ValidationErrors,
) {
    if p.source.is_some() && !matches!(p.json_type(), "string" | "integer" | "number") {
        errs.push(
            at("schema"),
            "a param filled from the tenant ID must be a string, integer or number",
        );
    }
}

impl SqlParam {
    /// The declared scalar type (`string` when missing).
    pub fn json_type(&self) -> &str {
        self.schema
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("string")
    }
}

fn default_sql_param_schema() -> Value {
    json!({ "type": "string" })
}

/// `[A-Za-z_][A-Za-z0-9_]{0,63}`: usable both as a `:placeholder` and as an
/// MCP argument name.
pub fn is_valid_sql_param_name(s: &str) -> bool {
    let mut b = s.bytes();
    s.len() <= MAX_NAME_LEN
        && b.next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

impl SqlSpec {
    pub fn params(&self) -> &[SqlParam] {
        match &self.mode {
            SqlMode::Query { params, .. } => params,
            _ => &[],
        }
    }

    pub fn derive_input(&self) -> DerivedInput {
        let fixed = |name: &str, desc: &str, required: bool| {
            let Value::Object(schema) = json!({
                "type": "object",
                "properties": { name: { "type": "string", "description": desc } },
                "required": if required { vec![name] } else { vec![] },
                "additionalProperties": false,
            }) else {
                unreachable!("json! object literal")
            };
            let bindings = vec![ArgBinding {
                arg: name.to_owned(),
                target: ArgTarget::SqlParam {
                    name: name.to_owned(),
                },
                required,
            }];
            DerivedInput { schema, bindings }
        };
        match &self.mode {
            SqlMode::Query { .. } => {}
            SqlMode::ListTables => {
                return fixed(
                    PATTERN_ARG,
                    "Only tables whose name contains this text (case-insensitive).",
                    false,
                )
            }
            SqlMode::DescribeTable => {
                return fixed(
                    TABLE_ARG,
                    "Table name, optionally schema-qualified (`orders` or `sales.orders`).",
                    true,
                )
            }
            SqlMode::RunSql => {
                return fixed(
                    SQL_ARG,
                    "One read-only SELECT statement. Write values inline; no placeholders.",
                    true,
                )
            }
        }
        let mut properties = Map::new();
        let mut required = Vec::new();
        let mut bindings = Vec::new();
        for p in self.params().iter().filter(|p| p.source.is_none()) {
            let mut schema = p.schema.clone();
            if let (Some(desc), Some(obj)) = (&p.description, schema.as_object_mut()) {
                obj.entry("description")
                    .or_insert_with(|| Value::String(desc.clone()));
            }
            properties.insert(p.name.clone(), schema);
            if p.required {
                required.push(Value::String(p.name.clone()));
            }
            bindings.push(ArgBinding {
                arg: p.name.clone(),
                target: ArgTarget::SqlParam {
                    name: p.name.clone(),
                },
                required: p.required,
            });
        }
        let Value::Object(schema) = json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }) else {
            unreachable!("json! object literal")
        };
        DerivedInput { schema, bindings }
    }

    /// Structural checks. Placeholder matching and the read-only SQL check
    /// need a SQL parser and run in the SQL executor.
    pub(crate) fn validate_into(&self, errs: &mut ValidationErrors) {
        let SqlMode::Query { sql, params } = &self.mode else {
            return;
        };
        if sql.trim().is_empty() {
            errs.push("kind.mode.sql", "must not be empty");
        } else if sql.len() > MAX_SQL_LEN {
            errs.push(
                "kind.mode.sql",
                format!("must be at most {MAX_SQL_LEN} bytes"),
            );
        }
        let mut seen = HashSet::new();
        for (i, p) in params.iter().enumerate() {
            let at = |f: &str| format!("kind.mode.params[{i}].{f}");
            if !is_valid_sql_param_name(&p.name) {
                errs.push(
                    at("name"),
                    "must start with a letter or _ and contain only a-z, A-Z, 0-9 or _ (max 64)",
                );
            }
            if !seen.insert(p.name.to_lowercase()) {
                errs.push(at("name"), format!("duplicate param `{}`", p.name));
            }
            validate_source(p, &at, errs);
            match p.schema.get("type").and_then(Value::as_str) {
                _ if !p.schema.is_object() => {
                    errs.push(at("schema"), "must be a JSON Schema object")
                }
                Some(t) if SQL_PARAM_TYPES.contains(&t) => {}
                None => {}
                Some(t) => errs.push(
                    at("schema"),
                    format!("type `{t}` is not supported; use string, integer, number or boolean"),
                ),
            }
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/db.rs"]
mod tests;

/// Checks the hosts a database connection is about to reach; `Err` is the
/// refusal shown to the agent. Hosted mode refuses private addresses.
pub type HostCheck = std::sync::Arc<
    dyn Fn(
            Vec<String>,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>
        + Send
        + Sync,
>;

/// The hosts a URL-style connection string names: every host in the
/// authority (`scheme://user:pw@h1:1,[::1]:2/db`) plus `host` and
/// `hostaddr` query parameters. An empty authority (a local socket) is
/// returned as `""`. `None` when the string isn't URL-shaped.
pub fn dsn_url_hosts(dsn: &str) -> Option<Vec<String>> {
    let (_, rest) = dsn.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let hosts_part = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let mut out = Vec::new();
    for h in hosts_part.split(',') {
        out.push(host_of_hostport(h));
    }
    if let Some((_, query)) = rest.split_once('?') {
        let query = query.split('#').next().unwrap_or_default();
        for pair in query.split('&') {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if k.eq_ignore_ascii_case("host") || k.eq_ignore_ascii_case("hostaddr") {
                for h in v.split(',') {
                    out.push(host_of_hostport(&percent_decode(h)));
                }
            }
        }
    }
    Some(out)
}

fn host_of_hostport(h: &str) -> String {
    let h = h.trim();
    let host = if let Some(rest) = h.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        match h.rsplit_once(':') {
            Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
            _ => h,
        }
    };
    percent_decode(host)
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
