//! Users of a tenant (accounts without admin rights, who hold keys), the
//! shared login namespace, and the tenant admin's choice of sign-in methods.

use chrono::{DateTime, Utc};
use forge_core::{InboundChoice, TenantId, ValidationErrors};
use uuid::Uuid;

use crate::people::{delete_member, set_member_projects};
use crate::{from_json, now, on_unique, parse_id, to_json, SignIn, StoreError, TenantStore};

const MAX_LOGIN: usize = 254;
const MAX_DISPLAY_NAME: usize = 200;

/// A user who holds access keys but does not manage the tenant. They may
/// also have a sign-in of their own (see `user_sign_in`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantUser {
    pub id: Uuid,
    pub login: String,
    pub display_name: String,
    /// `None` = every project.
    pub projects: Option<Vec<Uuid>>,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<String>,
    pub sign_in: SignIn,
    /// The member they sign in as, when they have a sign-in.
    pub member_id: Option<Uuid>,
    /// Empty for people added before one was asked for.
    pub contact_email: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewTenantUser {
    pub login: String,
    pub display_name: String,
    pub projects: Option<Vec<Uuid>>,
    pub contact_email: Option<String>,
}

/// Changes to a user. `projects: Some(None)` means all projects.
#[derive(Debug, Clone, Default)]
pub struct TenantUserPatch {
    pub display_name: Option<String>,
    pub projects: Option<Option<Vec<Uuid>>>,
    /// `None` keeps the one there is.
    pub contact_email: Option<String>,
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: String,
    login: String,
    display_name: String,
    projects: Option<String>,
    created_at: DateTime<Utc>,
    created_by: Option<String>,
    member_id: Option<String>,
    has_password: Option<bool>,
    contact_email: Option<String>,
}

impl TryFrom<UserRow> for TenantUser {
    type Error = StoreError;
    fn try_from(r: UserRow) -> Result<Self, StoreError> {
        Ok(TenantUser {
            id: parse_id(&r.id)?,
            login: r.login,
            display_name: r.display_name,
            projects: r
                .projects
                .as_deref()
                .map(|p| from_json(p, "user projects"))
                .transpose()?,
            created_at: r.created_at,
            created_by: r.created_by,
            sign_in: match (&r.member_id, r.has_password) {
                (None, _) => SignIn::None,
                (Some(_), Some(true)) => SignIn::Active,
                (Some(_), _) => SignIn::Invited,
            },
            member_id: r.member_id.as_deref().map(parse_id).transpose()?,
            contact_email: r.contact_email,
        })
    }
}

const USER_COLUMNS: &str =
    "id, login, display_name, projects, created_at, created_by, member_id, contact_email, \
     (SELECT a.password_hash IS NOT NULL FROM local_accounts a \
      WHERE a.member_id = tenant_users.member_id) AS has_password";

/// The user matching `cond` on `arg`, with their row locked.
pub(crate) async fn user_where(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    cond: &str,
    arg: Uuid,
) -> Result<Option<TenantUser>, StoreError> {
    sqlx::query_as::<_, UserRow>(&format!(
        "SELECT {USER_COLUMNS} FROM tenant_users WHERE {cond} FOR UPDATE"
    ))
    .bind(arg.to_string())
    .fetch_optional(&mut **tx)
    .await?
    .map(TenantUser::try_from)
    .transpose()
}

/// Serialises writers of `login` in `tenant` for the rest of `tx`, then
/// refuses it if someone other than the excepted member or user has it.
pub(crate) async fn claim_login_in(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    tenant: TenantId,
    login: &str,
    except_member: Option<Uuid>,
    except_user: Option<Uuid>,
) -> Result<(), StoreError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1 || ':' || lower($2)))")
        .bind(tenant.0.to_string())
        .bind(login)
        .execute(&mut **tx)
        .await?;
    if login_taken_in(tx, login, except_member, except_user).await? {
        return Err(StoreError::Conflict(login_conflict()));
    }
    Ok(())
}

pub(crate) fn login_conflict() -> String {
    "that login is already in use in this tenant".into()
}

pub(crate) fn validate_login(login: &str) -> Result<String, ValidationErrors> {
    let l = login.trim();
    let n = l.chars().count();
    if n == 0 || n > MAX_LOGIN || l.chars().any(char::is_control) {
        return Err(ValidationErrors::single(
            "login",
            format!("must be 1 to {MAX_LOGIN} characters, without control characters"),
        ));
    }
    Ok(l.to_owned())
}

/// A display name, trimmed, or what is wrong with it.
pub fn valid_display_name(name: &str) -> Result<String, ValidationErrors> {
    let n = name.trim();
    if n.chars().count() > MAX_DISPLAY_NAME || n.chars().any(char::is_control) {
        return Err(ValidationErrors::single(
            "display_name",
            format!("at most {MAX_DISPLAY_NAME} characters, without control characters"),
        ));
    }
    Ok(n.to_owned())
}

impl TenantStore {
    /// Whether `login` is already a member's email (else subject) or a
    /// user's or local account's login in this tenant, ignoring case.
    pub async fn login_taken(&self, login: &str) -> Result<bool, StoreError> {
        let mut tx = self.pg_tx().await?;
        let taken = login_taken_in(&mut tx, login.trim(), None, None).await?;
        tx.commit().await?;
        Ok(taken)
    }

    /// Serialises writers of the same login in this tenant for the rest of
    /// `tx`, then refuses the login if it is already in use.
    pub(crate) async fn claim_login(
        &self,
        tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
        login: &str,
    ) -> Result<(), StoreError> {
        self.claim_login_for(tx, login, None).await
    }

    /// Like [`claim_login`](Self::claim_login), ignoring the login that
    /// the member `except` already holds (their own email or subject).
    pub(crate) async fn claim_login_for(
        &self,
        tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
        login: &str,
        except: Option<Uuid>,
    ) -> Result<(), StoreError> {
        claim_login_in(tx, self.tenant, login, except, None).await
    }

    pub async fn add_user(&self, u: &NewTenantUser, by: &str) -> Result<TenantUser, StoreError> {
        let login = validate_login(&u.login)?;
        let mut display_name = valid_display_name(&u.display_name)?;
        if display_name.is_empty() {
            display_name.clone_from(&login);
        }
        self.check_projects(&u.projects).await?;
        let mut tx = self.pg_tx().await?;
        self.claim_login(&mut tx, &login).await?;
        let row = sqlx::query_as::<_, UserRow>(&format!(
            "INSERT INTO tenant_users (id, login, display_name, projects, created_at, created_by, contact_email) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING {USER_COLUMNS}"
        ))
        .bind(Uuid::new_v4().to_string())
        .bind(&login)
        .bind(&display_name)
        .bind(u.projects.as_ref().map(to_json))
        .bind(now())
        .bind(by)
        .bind(&u.contact_email)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| on_unique(e, login_conflict))?;
        tx.commit().await?;
        row.try_into()
    }

    pub async fn list_users(&self) -> Result<Vec<TenantUser>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let rows = sqlx::query_as::<_, UserRow>(&format!(
            "SELECT {USER_COLUMNS} FROM tenant_users ORDER BY created_at, id"
        ))
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.into_iter().map(TenantUser::try_from).collect()
    }

    pub async fn get_user(&self, id: Uuid) -> Result<TenantUser, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row = sqlx::query_as::<_, UserRow>(&format!(
            "SELECT {USER_COLUMNS} FROM tenant_users WHERE id = $1"
        ))
        .bind(id.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.ok_or(StoreError::NotFound("user"))?.try_into()
    }

    pub async fn update_user(
        &self,
        id: Uuid,
        p: &TenantUserPatch,
    ) -> Result<TenantUser, StoreError> {
        if let Some(projects) = &p.projects {
            self.check_projects(projects).await?;
        }
        let display_name = p
            .display_name
            .as_deref()
            .map(valid_display_name)
            .transpose()?;
        let mut tx = self.pg_tx().await?;
        let mut u = user_where(&mut tx, "id = $1", id)
            .await?
            .ok_or(StoreError::NotFound("user"))?;
        if let Some(n) = display_name {
            u.display_name = if n.is_empty() { u.login.clone() } else { n };
        }
        if let Some(projects) = &p.projects {
            u.projects = projects.clone();
        }
        if let Some(e) = &p.contact_email {
            u.contact_email = Some(e.clone());
        }
        sqlx::query("UPDATE tenant_users SET display_name = $1, projects = $2, contact_email = $4 WHERE id = $3")
            .bind(&u.display_name)
            .bind(u.projects.as_ref().map(to_json))
            .bind(id.to_string())
            .bind(&u.contact_email)
            .execute(&mut *tx)
            .await?;
        // Their sign-in reaches the same projects.
        if let Some(m) = u.member_id {
            set_member_projects(&mut tx, m, &u.projects).await?;
        }
        tx.commit().await?;
        Ok(u)
    }

    /// Removes a user; their access keys and sign-in go with them.
    pub async fn remove_user(&self, id: Uuid) -> Result<TenantUser, StoreError> {
        let mut tx = self.pg_tx().await?;
        let u = user_where(&mut tx, "id = $1", id)
            .await?
            .ok_or(StoreError::NotFound("user"))?;
        if let Some(m) = u.member_id {
            delete_member(&mut tx, m).await?;
        }
        sqlx::query("DELETE FROM tenant_users WHERE id = $1")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(u)
    }

    /// The tenant's `external_ref`; see `TenantStore::external_ref`.
    pub(crate) async fn hosted_external_ref(&self) -> Result<Option<String>, StoreError> {
        let row: Option<Option<String>> =
            sqlx::query_scalar("SELECT external_ref FROM tenants WHERE id = $1")
                .bind(self.tenant.0.to_string())
                .fetch_optional(self.store.operator_pool()?)
                .await?;
        row.ok_or(StoreError::NotFound("tenant"))
    }

    /// The sign-in methods this tenant's admin switched on (within the
    /// operator's ceiling, which `TenantPolicy.inbound` holds).
    pub async fn inbound_choice(&self) -> Result<InboundChoice, StoreError> {
        let pool = self.store.operator_pool()?;
        let raw: Option<String> =
            sqlx::query_scalar("SELECT inbound_choice FROM tenants WHERE id = $1")
                .bind(self.tenant.0.to_string())
                .fetch_optional(pool)
                .await?;
        from_json(
            &raw.ok_or(StoreError::NotFound("tenant"))?,
            "inbound choice",
        )
    }

    pub async fn set_inbound_choice(&self, c: &InboundChoice) -> Result<(), StoreError> {
        let pool = self.store.operator_pool()?;
        let done = sqlx::query("UPDATE tenants SET inbound_choice = $1 WHERE id = $2")
            .bind(to_json(c))
            .bind(self.tenant.0.to_string())
            .execute(pool)
            .await?
            .rows_affected();
        if done == 0 {
            return Err(StoreError::NotFound("tenant"));
        }
        Ok(())
    }
}

async fn login_taken_in(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    login: &str,
    except_member: Option<Uuid>,
    except_user: Option<Uuid>,
) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM tenant_members WHERE lower(coalesce(email, subject)) = lower($1) AND id <> $2) \
         OR EXISTS (SELECT 1 FROM tenant_users WHERE lower(login) = lower($1) AND id <> $3) \
         OR EXISTS (SELECT 1 FROM local_accounts WHERE lower(login) = lower($1))",
    )
    .bind(login)
    .bind(except_member.map_or_else(String::new, |m| m.to_string()))
    .bind(except_user.map_or_else(String::new, |u| u.to_string()))
    .fetch_one(&mut **tx)
    .await?)
}
