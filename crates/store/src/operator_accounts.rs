//! Hosted dashboard accounts. Tenant members and operator API tokens
//! have separate credentials and lifetimes.

use chrono::{DateTime, Utc};
use forge_core::ValidationErrors;
use uuid::Uuid;

use crate::{on_unique, parse_id, Backoff, OperatorStore, StoreError, OPERATOR_SCOPES};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorAccount {
    pub id: Uuid,
    pub username: String,
    pub scopes: Vec<String>,
    pub disabled: bool,
}

impl OperatorAccount {
    /// Also checked before prompting for a new password in the CLI.
    pub fn validate_scopes(scopes: &[String]) -> Result<(), ValidationErrors> {
        let mut errs = ValidationErrors::default();
        if scopes.is_empty() {
            errs.push("scopes", "name at least one scope");
        }
        for (i, scope) in scopes.iter().enumerate() {
            if !OPERATOR_SCOPES.contains(&scope.as_str()) {
                errs.push(
                    format!("scopes[{i}]"),
                    format!("unknown scope; use one of {}", OPERATOR_SCOPES.join(", ")),
                );
            } else if scopes[..i].contains(scope) {
                errs.push(format!("scopes[{i}]"), "duplicate scope");
            }
        }
        errs.into_result()
    }
}

impl OperatorStore {
    /// The caller validates the username and supplies an already hashed password.
    pub async fn create_operator(
        &self,
        username: &str,
        phc: &str,
        scopes: &[String],
    ) -> Result<OperatorAccount, StoreError> {
        OperatorAccount::validate_scopes(scopes)?;
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO operator_accounts (id, username, password_hash, scopes)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(id.to_string())
        .bind(username)
        .bind(phc)
        .bind(scopes)
        .execute(self.pool())
        .await
        .map_err(|e| on_unique(e, || "an operator with that username already exists".into()))?;
        Ok(OperatorAccount {
            id,
            username: username.to_owned(),
            scopes: scopes.to_vec(),
            disabled: false,
        })
    }

    /// Disabled accounts take the same dummy verification path as unknown names.
    pub async fn operator_credentials(
        &self,
        username: &str,
    ) -> Result<Option<(Uuid, String)>, StoreError> {
        sqlx::query_as::<_, (String, String)>(
            "SELECT id, password_hash FROM operator_accounts
             WHERE lower(username) = $1 AND NOT disabled",
        )
        .bind(username.to_ascii_lowercase())
        .fetch_optional(self.pool())
        .await?
        .map(|(id, hash)| Ok((parse_id(&id)?, hash)))
        .transpose()
    }

    /// Verification happens outside the transaction. Lock and recheck the
    /// verified credentials so a concurrent reset either prevents issuance
    /// or revokes the newly committed session.
    pub async fn start_operator_session(
        &self,
        id: Uuid,
        verified_phc: &str,
        session_hash: &str,
        keys: &[String],
    ) -> Result<Option<OperatorAccount>, StoreError> {
        let mut tx = self.pool().begin().await?;
        let Some((username, scopes)) = sqlx::query_as::<_, (String, Vec<String>)>(
            "SELECT username, scopes FROM operator_accounts
             WHERE id = $1 AND password_hash = $2 AND NOT disabled FOR UPDATE",
        )
        .bind(id.to_string())
        .bind(verified_phc)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(None);
        };
        sqlx::query("INSERT INTO operator_sessions (session_hash, operator_id) VALUES ($1, $2)")
            .bind(session_hash)
            .bind(id.to_string())
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM operator_backoff WHERE key = ANY($1)")
            .bind(keys)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(OperatorAccount {
            id,
            username,
            scopes,
            disabled: false,
        }))
    }

    pub async fn operator_session(
        &self,
        hash: &str,
    ) -> Result<Option<(OperatorAccount, DateTime<Utc>, DateTime<Utc>)>, StoreError> {
        let row = sqlx::query_as::<_, (String, String, Vec<String>, DateTime<Utc>, DateTime<Utc>)>(
            "SELECT a.id, a.username, a.scopes, s.created_at, s.last_seen_at
             FROM operator_sessions s JOIN operator_accounts a ON a.id = s.operator_id
             WHERE s.session_hash = $1 AND NOT a.disabled",
        )
        .bind(hash)
        .fetch_optional(self.pool())
        .await?;
        row.map(|(id, username, scopes, created, seen)| {
            Ok((
                OperatorAccount {
                    id: parse_id(&id)?,
                    username,
                    scopes,
                    disabled: false,
                },
                created,
                seen,
            ))
        })
        .transpose()
    }

    pub async fn touch_operator_session(&self, hash: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE operator_sessions SET last_seen_at = now() WHERE session_hash = $1")
            .bind(hash)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn delete_operator_session(&self, hash: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM operator_sessions WHERE session_hash = $1")
            .bind(hash)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn purge_operator_sessions(
        &self,
        created_before: DateTime<Utc>,
        seen_before: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM operator_sessions WHERE created_at < $1 OR last_seen_at < $2")
            .bind(created_before)
            .bind(seen_before)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn operator_locked_until(
        &self,
        keys: &[String],
    ) -> Result<Option<DateTime<Utc>>, StoreError> {
        Ok(
            sqlx::query_scalar(
                "SELECT max(locked_until) FROM operator_backoff WHERE key = ANY($1)",
            )
            .bind(keys)
            .fetch_one(self.pool())
            .await?,
        )
    }

    /// Serialize increments on each key across servers. Never hold these
    /// locks while computing a password hash.
    pub async fn record_operator_failure(
        &self,
        keys: &[String],
        forget_before: DateTime<Utc>,
        fail: impl Fn(Backoff) -> Backoff,
    ) -> Result<(), StoreError> {
        let mut tx = self.pool().begin().await?;
        sqlx::query("DELETE FROM operator_backoff WHERE last_failure_at < $1")
            .bind(forget_before)
            .execute(&mut *tx)
            .await?;
        for key in keys {
            let (failures,last_failure_at,locked_until) = sqlx::query_as::<_, (i64, DateTime<Utc>, Option<DateTime<Utc>>)>(
                "INSERT INTO operator_backoff (key, failures, last_failure_at) VALUES ($1, 0, now())
                 ON CONFLICT (key) DO UPDATE SET key = excluded.key
                 RETURNING failures, last_failure_at, locked_until",
            )
            .bind(key)
            .fetch_one(&mut *tx)
            .await?;
            let entry = fail(Backoff {
                key: key.clone(),
                failures: u32::try_from(failures).unwrap_or(u32::MAX),
                last_failure_at,
                locked_until,
            });
            sqlx::query("UPDATE operator_backoff SET failures = $2, last_failure_at = $3, locked_until = $4 WHERE key = $1")
                .bind(key)
                .bind(i64::from(entry.failures))
                .bind(entry.last_failure_at)
                .bind(entry.locked_until)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Replaces the password without re-enabling a disabled account. Clears
    /// username backoff, but leaves the client address limits in place.
    pub async fn reset_operator(&self, username: &str, phc: &str) -> Result<(), StoreError> {
        let mut tx = self.pool().begin().await?;
        let name = username.to_ascii_lowercase();
        let id = sqlx::query_scalar::<_, String>(
            "UPDATE operator_accounts SET password_hash = $1 WHERE lower(username) = $2 RETURNING id",
        )
        .bind(phc)
        .bind(&name)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("operator"))?;
        revoke_sessions(&mut tx, &id).await?;
        sqlx::query("DELETE FROM operator_backoff WHERE key = $1")
            .bind(format!("user:{name}"))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn disable_operator(&self, username: &str) -> Result<(), StoreError> {
        let mut tx = self.pool().begin().await?;
        let id = sqlx::query_scalar::<_, String>(
            "UPDATE operator_accounts SET disabled = true WHERE lower(username) = $1 RETURNING id",
        )
        .bind(username.to_ascii_lowercase())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("operator"))?;
        revoke_sessions(&mut tx, &id).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn revoke_sessions(conn: &mut sqlx::PgConnection, id: &str) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM operator_sessions WHERE operator_id = $1")
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}
