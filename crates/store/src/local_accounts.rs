//! Password sign-in for tenant admins: the account (login and password
//! hash, lockout, reset notice) and the one-time links that set or reset
//! the password. Links are stored only as hashes.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use crate::api_keys::random_secret;
use crate::tenant_users::{login_conflict, validate_login};
use crate::{key_hash, now, on_unique, parse_id, StoreError, TenantStore};

const INVITE_HOURS: i64 = 24;
const RESET_HOURS: i64 = 1;
const LINK_PREFIX: &str = "fl_";
/// Failed sign-ins that lock an account...
const LOCK_AFTER: i32 = 5;
/// ...for this long.
const LOCK_MINUTES: i64 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Invite,
    Reset,
}

impl LinkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkKind::Invite => "invite",
            LinkKind::Reset => "reset",
        }
    }

    fn lifetime(self) -> Duration {
        Duration::hours(match self {
            LinkKind::Invite => INVITE_HOURS,
            LinkKind::Reset => RESET_HOURS,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalAccount {
    pub member_id: Uuid,
    pub login: String,
    pub has_password: bool,
    pub locked_until: Option<DateTime<Utc>>,
    pub reset_by: Option<String>,
    pub reset_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct AccountRow {
    member_id: String,
    login: String,
    password_hash: Option<String>,
    locked_until: Option<DateTime<Utc>>,
    reset_by: Option<String>,
    reset_at: Option<DateTime<Utc>>,
}

const ACCOUNT_COLUMNS: &str = "member_id, login, password_hash, locked_until, reset_by, reset_at";

impl AccountRow {
    fn into_parts(self) -> Result<(LocalAccount, Option<String>), StoreError> {
        Ok((
            LocalAccount {
                member_id: parse_id(&self.member_id)?,
                login: self.login,
                has_password: self.password_hash.is_some(),
                locked_until: self.locked_until,
                reset_by: self.reset_by,
                reset_at: self.reset_at,
            },
            self.password_hash,
        ))
    }
}

/// Issues a link for the account of `member_id` in the transaction's
/// tenant, cancelling its older open links: `(secret, expires_at)`.
pub(crate) async fn insert_link(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    member_id: Uuid,
    kind: LinkKind,
    by: &str,
) -> Result<(String, DateTime<Utc>), StoreError> {
    let secret = random_secret(LINK_PREFIX);
    let ts = now();
    let expires = ts + kind.lifetime();
    // Locking the account row serialises concurrent issuers.
    sqlx::query_scalar::<_, String>(
        "SELECT member_id FROM local_accounts WHERE member_id = $1 FOR UPDATE",
    )
    .bind(member_id.to_string())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound("account"))?;
    sqlx::query(
        "UPDATE credential_links SET used_at = $2 WHERE member_id = $1 AND used_at IS NULL",
    )
    .bind(member_id.to_string())
    .bind(ts)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO credential_links (id, member_id, kind, token_hash, expires_at, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(member_id.to_string())
    .bind(kind.as_str())
    .bind(key_hash(&secret))
    .bind(expires)
    .bind(by)
    .execute(&mut **tx)
    .await?;
    Ok((secret, expires))
}

impl TenantStore {
    /// Gives `member_id` a password account under `login`, without a
    /// password yet. The login shares the tenant's namespace with members
    /// and users.
    pub async fn create_account(&self, member_id: Uuid, login: &str) -> Result<(), StoreError> {
        let login = validate_login(login)?;
        let mut tx = self.pg_tx().await?;
        self.claim_login_for(&mut tx, &login, Some(member_id))
            .await?;
        sqlx::query("INSERT INTO local_accounts (member_id, login) VALUES ($1, $2)")
            .bind(member_id.to_string())
            .bind(&login)
            .execute(&mut *tx)
            .await
            .map_err(|e| on_unique(e, login_conflict))?;
        tx.commit().await?;
        Ok(())
    }

    /// A new link for the account of `member_id`: `(secret, expires_at)`,
    /// shown only now. Older open links of that member stop working.
    pub async fn issue_link(
        &self,
        member_id: Uuid,
        kind: LinkKind,
        by: &str,
    ) -> Result<(String, DateTime<Utc>), StoreError> {
        let mut tx = self.pg_tx().await?;
        let link = insert_link(&mut tx, member_id, kind, by).await?;
        tx.commit().await?;
        Ok(link)
    }

    /// Uses a link once: sets the account's password hash. A reset also
    /// records who issued it (for a notice at next sign-in) and ends the
    /// person's portal sessions. `NotFound("link")` when the secret is
    /// unknown, used, cancelled or expired.
    pub async fn consume_link(
        &self,
        secret: &str,
        new_hash: &str,
    ) -> Result<LocalAccount, StoreError> {
        let ts = now();
        let mut tx = self.pg_tx().await?;
        let link: Option<(String, String, String)> = sqlx::query_as(
            "UPDATE credential_links SET used_at = $2 \
             WHERE token_hash = $1 AND used_at IS NULL AND expires_at > now() \
             RETURNING member_id, kind, created_by",
        )
        .bind(key_hash(secret))
        .bind(ts)
        .fetch_optional(&mut *tx)
        .await?;
        let (member_id, kind, created_by) = link.ok_or(StoreError::NotFound("link"))?;
        let reset = kind == LinkKind::Reset.as_str();
        let row = sqlx::query_as::<_, AccountRow>(&format!(
            "UPDATE local_accounts SET password_hash = $2, failed_count = 0, locked_until = NULL, \
             reset_by = CASE WHEN $3 THEN $4 ELSE reset_by END, \
             reset_at = CASE WHEN $3 THEN $5 ELSE reset_at END, \
             notice_pending = CASE WHEN $3 THEN true ELSE notice_pending END \
             WHERE member_id = $1 RETURNING {ACCOUNT_COLUMNS}"
        ))
        .bind(&member_id)
        .bind(new_hash)
        .bind(reset)
        .bind(&created_by)
        .bind(ts)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("link"))?;
        if reset {
            sqlx::query(
                "DELETE FROM portal_sessions WHERE identity_id = \
                 (SELECT identity_id FROM tenant_members WHERE id = $1)",
            )
            .bind(&member_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(row.into_parts()?.0)
    }

    /// The account an open link (unused, not cancelled, not expired) is
    /// for, without using the link.
    pub async fn link_account(&self, secret: &str) -> Result<Option<LocalAccount>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row = sqlx::query_as::<_, AccountRow>(
            "SELECT a.member_id, a.login, a.password_hash, a.locked_until, a.reset_by, a.reset_at \
             FROM credential_links l JOIN local_accounts a ON a.member_id = l.member_id \
             WHERE l.token_hash = $1 AND l.used_at IS NULL AND l.expires_at > now()",
        )
        .bind(key_hash(secret))
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(|r| r.into_parts().map(|(a, _)| a)).transpose()
    }

    /// The account with this login (case-insensitive) and its stored hash.
    pub async fn account_for_login(
        &self,
        login: &str,
    ) -> Result<Option<(LocalAccount, Option<String>)>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row = sqlx::query_as::<_, AccountRow>(&format!(
            "SELECT {ACCOUNT_COLUMNS} FROM local_accounts WHERE lower(login) = lower($1)"
        ))
        .bind(login.trim())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(AccountRow::into_parts).transpose()
    }

    /// The login of everyone here with a password account, by identity.
    pub async fn logins_by_identity(&self) -> Result<HashMap<Uuid, String>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT m.identity_id, a.login FROM local_accounts a \
             JOIN tenant_members m ON m.id = a.member_id WHERE m.identity_id IS NOT NULL",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.into_iter()
            .map(|(id, login)| Ok((parse_id(&id)?, login)))
            .collect()
    }

    /// The password account of `member_id`, if it has one.
    pub async fn account_for_member(
        &self,
        member_id: Uuid,
    ) -> Result<Option<LocalAccount>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row = sqlx::query_as::<_, AccountRow>(&format!(
            "SELECT {ACCOUNT_COLUMNS} FROM local_accounts WHERE member_id = $1"
        ))
        .bind(member_id.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(|r| r.into_parts().map(|(a, _)| a)).transpose()
    }

    /// Sets the account's stored password hash (a PHC string) as given,
    /// for carrying a password from another store. No link, no notice.
    pub async fn set_password_hash(&self, member_id: Uuid, phc: &str) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        let n = sqlx::query("UPDATE local_accounts SET password_hash = $2 WHERE member_id = $1")
            .bind(member_id.to_string())
            .bind(phc)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound("account"));
        }
        tx.commit().await?;
        Ok(())
    }

    /// Records a sign-in attempt. Success clears the failure count and any
    /// lock; the fifth failure in a row locks the account for 15 minutes.
    pub async fn note_login(
        &self,
        member_id: Uuid,
        ok: bool,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        let sql = if ok {
            "UPDATE local_accounts SET failed_count = 0, locked_until = NULL WHERE member_id = $1"
        } else {
            // A live lock is left alone (failures during it neither count
            // nor extend it). Otherwise an expired lock restarts the count,
            // and the fifth failure locks and zeroes the count.
            "UPDATE local_accounts SET              failed_count = CASE WHEN (CASE WHEN locked_until IS NULL THEN failed_count ELSE 0 END) + 1 >= $2                  THEN 0 ELSE (CASE WHEN locked_until IS NULL THEN failed_count ELSE 0 END) + 1 END,              locked_until = CASE WHEN (CASE WHEN locked_until IS NULL THEN failed_count ELSE 0 END) + 1 >= $2                  THEN $3 ELSE NULL END              WHERE member_id = $1 AND (locked_until IS NULL OR locked_until <= $4)"
        };
        let mut q = sqlx::query(sql).bind(member_id.to_string());
        if !ok {
            q = q
                .bind(LOCK_AFTER)
                .bind(at + Duration::minutes(LOCK_MINUTES))
                .bind(at);
        }
        q.execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Returns and clears a pending reset notice: who reset the password
    /// and when.
    pub async fn take_notice(
        &self,
        member_id: Uuid,
    ) -> Result<Option<(String, DateTime<Utc>)>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row: Option<(Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
            "UPDATE local_accounts SET notice_pending = false \
             WHERE member_id = $1 AND notice_pending RETURNING reset_by, reset_at",
        )
        .bind(member_id.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row.and_then(|(by, at)| Some((by?, at?))))
    }
}
