//! A tenant user's own sign-in. It is a member (role `member`, the user's
//! projects) with a password account under the user's login, linked from
//! the user's row and left out of member lists. The user and their keys
//! stay as they are, with or without it.

use chrono::{DateTime, Utc};
use forge_core::{MemberRole, Tenant, TenantId};
use uuid::Uuid;

use crate::people::{delete_member, insert_local_member, set_member_projects};
use crate::tenant_users::{claim_login_in, user_where};
use crate::{key_hash, now, parse_id, OperatorStore, StoreError, TenantStore, TenantUser};

/// Whether a tenant user can sign in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SignIn {
    /// No sign-in.
    #[default]
    None,
    /// Has one, without a password yet.
    Invited,
    Active,
}

/// An account some tenant has under a login. No `Debug`: it holds the
/// password hash.
pub struct LoginMatch {
    pub tenant: Tenant,
    pub member_id: Uuid,
    pub hash: Option<String>,
    pub locked_until: Option<DateTime<Utc>>,
}

impl TenantStore {
    /// Gives a user a sign-in without a password yet: member `member_id`,
    /// bound to `identity`. Returns the linked member, which is the
    /// existing one when the user already has a sign-in.
    pub async fn attach_sign_in(
        &self,
        user_id: Uuid,
        member_id: Uuid,
        identity: Uuid,
        by: &str,
    ) -> Result<Uuid, StoreError> {
        let mut tx = self.pg_tx().await?;
        // Locks the user's row, so two of these can't both make a member.
        let user = user_where(&mut tx, "id = $1", user_id)
            .await?
            .ok_or(StoreError::NotFound("user"))?;
        if let Some(m) = user.member_id {
            tx.commit().await?;
            return Ok(m);
        }
        claim_login_in(&mut tx, self.tenant, &user.login, None, Some(user_id)).await?;
        insert_local_member(
            &mut tx,
            member_id,
            identity,
            &user.login,
            MemberRole::Member,
            by,
            None,
        )
        .await?;
        set_member_projects(&mut tx, member_id, &user.projects).await?;
        sqlx::query("UPDATE tenant_users SET member_id = $1 WHERE id = $2")
            .bind(member_id.to_string())
            .bind(user_id.to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(member_id)
    }

    /// Takes a user's sign-in away, with its sessions, links, app access
    /// and upstream connections. The user and their keys stay.
    pub async fn detach_sign_in(&self, user_id: Uuid) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        let user = user_where(&mut tx, "id = $1", user_id)
            .await?
            .ok_or(StoreError::NotFound("user"))?;
        if let Some(m) = user.member_id {
            delete_member(&mut tx, m).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The user whose sign-in `member_id` is, if it is one.
    pub async fn user_for_member(&self, member_id: Uuid) -> Result<Option<TenantUser>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let u = user_where(&mut tx, "member_id = $1", member_id).await?;
        tx.commit().await?;
        Ok(u)
    }

    /// Sets a new password hash for someone who is signed in with the
    /// session `keep_session`: their other sessions end and open links
    /// stop working. `NotFound("account")` when `old_hash`, the one just
    /// checked, isn't theirs any more.
    pub async fn change_password(
        &self,
        member_id: Uuid,
        old_hash: &str,
        new_hash: &str,
        keep_session: &str,
    ) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        let changed = sqlx::query(
            "UPDATE local_accounts SET password_hash = $2, failed_count = 0, locked_until = NULL \
             WHERE member_id = $1 AND password_hash = $3",
        )
        .bind(member_id.to_string())
        .bind(new_hash)
        .bind(old_hash)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound("account"));
        }
        sqlx::query(
            "UPDATE credential_links SET used_at = $2 WHERE member_id = $1 AND used_at IS NULL",
        )
        .bind(member_id.to_string())
        .bind(now())
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM portal_sessions WHERE token_hash <> $2 AND identity_id = \
             (SELECT identity_id FROM tenant_members WHERE id = $1)",
        )
        .bind(member_id.to_string())
        .bind(key_hash(keep_session))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

impl OperatorStore {
    /// The accounts under `login` (ignoring case) in every active tenant,
    /// at most `limit`.
    pub async fn accounts_for_login(
        &self,
        login: &str,
        limit: i64,
    ) -> Result<Vec<LoginMatch>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            tenant_id: String,
            member_id: String,
            password_hash: Option<String>,
            locked_until: Option<DateTime<Utc>>,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT a.tenant_id, a.member_id, a.password_hash, a.locked_until \
             FROM local_accounts a JOIN tenants t ON t.id = a.tenant_id \
             WHERE lower(a.login) = lower($1) AND t.status = 'active' \
             ORDER BY a.tenant_id LIMIT $2",
        )
        .bind(login.trim())
        .bind(limit)
        .fetch_all(self.pool())
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(LoginMatch {
                tenant: self.get_tenant(TenantId(parse_id(&r.tenant_id)?)).await?,
                member_id: parse_id(&r.member_id)?,
                hash: r.password_hash,
                locked_until: r.locked_until,
            });
        }
        Ok(out)
    }
}
