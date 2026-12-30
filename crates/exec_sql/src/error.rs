//! Executor errors and DSN redaction.

use forge_core::ValidationErrors;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SqlError {
    #[error("{0}")]
    InvalidArgs(ValidationErrors),
    /// The statement failed the read-only check (layers 3â€“4).
    #[error("query rejected: {0}")]
    Rejected(String),
    /// Missing connection, unresolvable secret, malformed DSN.
    #[error("{0}")]
    Config(String),
    #[error("could not connect to the database: {0}")]
    Connect(String),
    #[error("the query did not finish within {0} ms")]
    Timeout(u32),
    #[error("database error: {0}")]
    Database(String),
    /// A write changed more rows than the connection allows; rolled back.
    #[error(
        "the statement would change {}{affected} rows, more than this connection allows ({max}); nothing was changed",
        if *at_least { "at least " } else { "" }
    )]
    TooManyRows {
        affected: u64,
        max: u32,
        at_least: bool,
    },
}

impl SqlError {
    pub(crate) fn connect(e: sqlx::Error) -> Self {
        SqlError::Connect(e.to_string())
    }

    pub fn redact(self, r: &Redactor) -> Self {
        match self {
            SqlError::Rejected(m) => SqlError::Rejected(r.apply(&m)),
            SqlError::Config(m) => SqlError::Config(r.apply(&m)),
            SqlError::Connect(m) => SqlError::Connect(r.apply(&m)),
            SqlError::Database(m) => SqlError::Database(r.apply(&m)),
            other => other,
        }
    }
}

impl From<sqlx::Error> for SqlError {
    fn from(e: sqlx::Error) -> Self {
        if let sqlx::Error::Database(d) = &e {
            // Postgres query_canceled; MySQL 3024 max_execution_time exceeded.
            if d.code().as_deref() == Some("57014")
                || d.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
                    .is_some_and(|m| m.number() == 3024)
            {
                return SqlError::Timeout(0);
            }
            let refused = match d.try_downcast_ref::<sqlx::postgres::PgDatabaseError>() {
                Some(p) => pg_refused(p.code()),
                None => d
                    .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
                    .is_some_and(|m| mysql_refused(m.number())),
            };
            let message = d.message().to_owned();
            return if refused {
                SqlError::Connect(message)
            } else {
                SqlError::Database(message)
            };
        }
        match e {
            sqlx::Error::PoolTimedOut
            | sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::Configuration(_) => SqlError::Connect(e.to_string()),
            other => SqlError::Database(other.to_string()),
        }
    }
}

/// Whether Postgres refused the login (class 28) or doesn't know the
/// database.
pub(crate) fn pg_refused(code: &str) -> bool {
    code.starts_with("28") || code == "3D000"
}

/// Whether MySQL refused the login or the database, or doesn't know it.
pub(crate) fn mysql_refused(number: u16) -> bool {
    matches!(number, 1044 | 1045 | 1049)
}

/// Strips the DSN and its password from messages before they leave the executor.
pub struct Redactor(Vec<String>);

impl Redactor {
    pub fn new(dsn: &str) -> Self {
        let mut secrets = vec![dsn.to_owned()];
        if let Ok(u) = url::Url::parse(dsn) {
            if let Some(pw) = u.password() {
                secrets.push(pw.to_owned());
                if let Ok(decoded) = urldecode(pw) {
                    secrets.push(decoded);
                }
            }
            // Credentials passed as query parameters (Elasticsearch, DynamoDB).
            for (k, v) in u.query_pairs() {
                let k = k.to_ascii_lowercase();
                if k.contains("key")
                    || k.contains("token")
                    || k.contains("password")
                    || k.contains("secret")
                {
                    secrets.push(v.into_owned());
                }
            }
        }
        // libpq key=value form: `password=...`.
        for part in dsn.split_whitespace() {
            if let Some(pw) = part.strip_prefix("password=") {
                secrets.push(pw.trim_matches('\'').to_owned());
            }
        }
        // ADO.NET / JDBC form (SQL Server): `Password=...;` or `pwd=...;`.
        for part in dsn.split(';') {
            if let Some((k, v)) = part.split_once('=') {
                if matches!(k.trim().to_ascii_lowercase().as_str(), "password" | "pwd") {
                    secrets.push(v.trim().trim_matches(['\'', '"', '{', '}']).to_owned());
                }
            }
        }
        secrets.retain(|s| s.len() >= 3);
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Self(secrets)
    }

    pub fn apply(&self, msg: &str) -> String {
        self.0
            .iter()
            .fold(msg.to_owned(), |m, s| m.replace(s.as_str(), "***"))
    }
}

pub(crate) fn urldecode(s: &str) -> Result<String, std::string::FromUtf8Error> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out)
}
