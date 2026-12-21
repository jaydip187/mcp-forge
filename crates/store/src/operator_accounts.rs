//! Hosted dashboard accounts. Tenant members and operator API tokens
//! have separate credentials and lifetimes.

use forge_core::ValidationErrors;
use uuid::Uuid;

use crate::{on_unique, OperatorStore, StoreError, OPERATOR_SCOPES};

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
