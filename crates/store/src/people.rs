//! People in hosted mode: global identities, tenant members, portal
//! sessions, one-time pending values (sign-in, handoff, embed, OAuth) and
//! the operator's admin audit log.

use chrono::{DateTime, Duration, Utc};
use forge_core::{AdminAuditEntry, Identity, Member, MemberRole, TenantId, ValidationErrors};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::api_keys::random_secret;
use crate::operator::OperatorStore;
use crate::{from_json, key_hash, now, on_unique, parse_id, to_json, StoreError, TenantStore};

/// A session ends after this long without use...
const SESSION_IDLE_HOURS: i64 = 12;
/// ...and this long after sign-in whatever happens.
const SESSION_MAX_DAYS: i64 = 7;
/// `last_seen_at` is written at most this often.
const TOUCH_SECS: i64 = 60;
const SESSION_PREFIX: &str = "fs_";
/// Most audit entries one call returns.
pub const MAX_ADMIN_AUDIT_PAGE: i64 = 500;

/// Create payload for a member: by email, by IdP subject, or both.
#[derive(Debug, Clone)]
pub struct NewMember {
    pub email: Option<String>,
    pub subject: Option<String>,
    pub role: MemberRole,
    pub projects: Option<Vec<Uuid>>,
}

/// Changes to a member. `projects: Some(None)` means all projects.
#[derive(Debug, Clone, Default)]
pub struct MemberPatch {
    pub role: Option<MemberRole>,
    pub projects: Option<Option<Vec<Uuid>>>,
}

#[derive(sqlx::FromRow)]
struct IdentityRow {
    id: String,
    issuer: String,
    subject: String,
    email: Option<String>,
    name: Option<String>,
}

impl TryFrom<IdentityRow> for Identity {
    type Error = StoreError;
    fn try_from(r: IdentityRow) -> Result<Self, StoreError> {
        Ok(Identity {
            id: parse_id(&r.id)?,
            issuer: r.issuer,
            subject: r.subject,
            email: r.email,
            name: r.name,
        })
    }
}

const IDENTITY_COLUMNS: &str = "id, issuer, subject, email, name";

#[derive(sqlx::FromRow)]
struct MemberRow {
    tenant_id: String,
    id: String,
    identity_id: Option<String>,
    email: Option<String>,
    subject: Option<String>,
    role: String,
    projects: Option<String>,
    created_at: DateTime<Utc>,
    contact_email: Option<String>,
}

impl TryFrom<MemberRow> for Member {
    type Error = StoreError;
    fn try_from(r: MemberRow) -> Result<Self, StoreError> {
        Ok(Member {
            id: parse_id(&r.id)?,
            tenant_id: TenantId(parse_id(&r.tenant_id)?),
            identity_id: r.identity_id.as_deref().map(parse_id).transpose()?,
            email: r.email,
            subject: r.subject,
            role: r.role.parse().map_err(StoreError::Corrupt)?,
            projects: r
                .projects
                .as_deref()
                .map(|p| from_json(p, "member projects"))
                .transpose()?,
            created_at: r.created_at,
            contact_email: r.contact_email,
        })
    }
}

const MEMBER_COLUMNS: &str =
    "tenant_id, id, identity_id, email, subject, role, projects, created_at, contact_email";

fn clean(s: &Option<String>) -> Option<String> {
    s.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn member_conflict() -> String {
    "a member with that email or subject already exists".into()
}

async fn member_where(
    tx: &mut Transaction<'static, Postgres>,
    cond: &str,
    arg: &str,
) -> Result<Option<Member>, StoreError> {
    sqlx::query_as::<_, MemberRow>(&format!(
        "SELECT {MEMBER_COLUMNS} FROM tenant_members WHERE {cond} FOR UPDATE"
    ))
    .bind(arg)
    .fetch_optional(&mut **tx)
    .await?
    .map(Member::try_from)
    .transpose()
}

/// Inserts a member bound to `identity` and its password account under
/// `login` (already validated and claimed), in the transaction's tenant.
pub(crate) async fn insert_local_member(
    tx: &mut Transaction<'static, Postgres>,
    member_id: Uuid,
    identity: Uuid,
    login: &str,
    role: MemberRole,
    by: &str,
    contact_email: Option<&str>,
) -> Result<Member, StoreError> {
    let row = sqlx::query_as::<_, MemberRow>(&format!(
        "INSERT INTO tenant_members (id, identity_id, role, created_at, created_by, contact_email) \
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING {MEMBER_COLUMNS}"
    ))
    .bind(member_id.to_string())
    .bind(identity.to_string())
    .bind(role.as_str())
    .bind(now())
    .bind(by)
    .bind(contact_email)
    .fetch_one(&mut **tx)
    .await
    .map_err(|e| on_unique(e, member_conflict))?;
    sqlx::query("INSERT INTO local_accounts (member_id, login) VALUES ($1, $2)")
        .bind(member_id.to_string())
        .bind(login)
        .execute(&mut **tx)
        .await
        .map_err(|e| on_unique(e, crate::tenant_users::login_conflict))?;
    row.try_into()
}

/// Deletes a member in the transaction's tenant, with their sessions,
/// grants and upstream connections.
pub(crate) async fn delete_member(
    tx: &mut Transaction<'static, Postgres>,
    id: Uuid,
) -> Result<Member, StoreError> {
    let m: Member = sqlx::query_as::<_, MemberRow>(&format!(
        "DELETE FROM tenant_members WHERE id = $1 RETURNING {MEMBER_COLUMNS}"
    ))
    .bind(id.to_string())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StoreError::NotFound("member"))?
    .try_into()?;
    if let Some(identity) = m.identity_id {
        for q in [
            "DELETE FROM portal_sessions WHERE identity_id = $1",
            "DELETE FROM oauth_grants WHERE subject = $1",
            // Their upstream connections go with them.
            "DELETE FROM oauth_tokens WHERE subject = $1",
        ] {
            sqlx::query(q)
                .bind(identity.to_string())
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(m)
}

/// Says which stored password hash was checked, without holding it.
pub fn password_proof(stored_hash: &str) -> String {
    key_hash(stored_hash)
}

async fn insert_session(
    tx: &mut Transaction<'static, Postgres>,
    identity: Uuid,
    from_link: bool,
) -> Result<(String, String), StoreError> {
    let token = random_secret(SESSION_PREFIX);
    let csrf = random_secret("");
    sqlx::query(
        "INSERT INTO portal_sessions \
         (token_hash, identity_id, csrf, created_at, last_seen_at, from_link) \
         VALUES ($1, $2, $3, $4, $4, $5)",
    )
    .bind(key_hash(&token))
    .bind(identity.to_string())
    .bind(&csrf)
    .bind(now())
    .bind(from_link)
    .execute(&mut **tx)
    .await?;
    Ok((token, csrf))
}

/// Sets a member's projects, dropping grants on projects they lose.
pub(crate) async fn set_member_projects(
    tx: &mut Transaction<'static, Postgres>,
    id: Uuid,
    projects: &Option<Vec<Uuid>>,
) -> Result<(), StoreError> {
    let m: Member = sqlx::query_as::<_, MemberRow>(&format!(
        "UPDATE tenant_members SET projects = $1 WHERE id = $2 RETURNING {MEMBER_COLUMNS}"
    ))
    .bind(projects.as_ref().map(to_json))
    .bind(id.to_string())
    .fetch_one(&mut **tx)
    .await?
    .try_into()?;
    revoke_out_of_reach(tx, &m).await
}

/// Deletes `identity`'s grants in this tenant that `member` may no longer use.
async fn revoke_out_of_reach(
    tx: &mut Transaction<'static, Postgres>,
    member: &Member,
) -> Result<(), StoreError> {
    let Some(identity) = member.identity_id else {
        return Ok(());
    };
    if let (MemberRole::Member, Some(projects)) = (member.role, &member.projects) {
        let keep: Vec<String> = projects.iter().map(Uuid::to_string).collect();
        sqlx::query("DELETE FROM oauth_grants WHERE subject = $1 AND NOT (project_id = ANY($2))")
            .bind(identity.to_string())
            .bind(&keep)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// The email and subject `m` is added with.
fn valid_member(m: &NewMember) -> Result<(Option<String>, Option<String>), ValidationErrors> {
    let (email, subject) = (clean(&m.email), clean(&m.subject));
    let mut errs = ValidationErrors::default();
    if email.is_none() && subject.is_none() {
        errs.push("email", "give an email or a subject");
    }
    if email
        .as_deref()
        .is_some_and(|e| !e.contains('@') || e.len() > 320)
    {
        errs.push("email", "not an email address");
    }
    if subject.as_deref().is_some_and(|s| s.len() > 255) {
        errs.push("subject", "at most 255 characters");
    }
    errs.into_result()?;
    Ok((email, subject))
}

impl TenantStore {
    pub(crate) async fn check_projects(
        &self,
        projects: &Option<Vec<Uuid>>,
    ) -> Result<(), StoreError> {
        for (i, p) in projects.iter().flatten().enumerate() {
            if let Err(StoreError::NotFound(_)) = self.ensure_project(*p).await {
                return Err(ValidationErrors::single(
                    format!("projects[{i}]"),
                    "no such project in this tenant",
                )
                .into());
            }
        }
        Ok(())
    }

    /// What [`add_member`](Self::add_member) would refuse, adding nobody.
    pub async fn check_member(&self, m: &NewMember) -> Result<(), StoreError> {
        let (email, subject) = valid_member(m)?;
        self.check_projects(&m.projects).await?;
        if let Some(login) = email.as_deref().or(subject.as_deref()) {
            if self.login_taken(login).await? {
                return Err(StoreError::Conflict(crate::tenant_users::login_conflict()));
            }
        }
        if let Some(subject) = &subject {
            let mut tx = self.pg_tx().await?;
            let taken = member_where(&mut tx, "subject = $1", subject).await?;
            tx.commit().await?;
            if taken.is_some() {
                return Err(StoreError::Conflict(member_conflict()));
            }
        }
        Ok(())
    }

    /// Adds a member, identified by email and/or IdP subject.
    pub async fn add_member(&self, m: &NewMember, by: &str) -> Result<Member, StoreError> {
        let (email, subject) = valid_member(m)?;
        self.check_projects(&m.projects).await?;
        let mut tx = self.pg_tx().await?;
        // A member's login is their email, else their subject.
        if let Some(login) = email.as_deref().or(subject.as_deref()) {
            self.claim_login(&mut tx, login).await?;
        }
        let row = sqlx::query_as::<_, MemberRow>(&format!(
            "INSERT INTO tenant_members (id, email, subject, role, projects, created_at, created_by) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING {MEMBER_COLUMNS}"
        ))
        .bind(Uuid::new_v4().to_string())
        .bind(&email)
        .bind(&subject)
        .bind(m.role.as_str())
        .bind(m.projects.as_ref().map(to_json))
        .bind(now())
        .bind(by)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| on_unique(e, member_conflict))?;
        tx.commit().await?;
        row.try_into()
    }

    pub async fn list_members(&self) -> Result<Vec<Member>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let rows = sqlx::query_as::<_, MemberRow>(&format!(
            "SELECT {MEMBER_COLUMNS} FROM tenant_members m \
             WHERE NOT EXISTS (SELECT 1 FROM tenant_users u WHERE u.member_id = m.id) \
             ORDER BY created_at, id"
        ))
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.into_iter().map(Member::try_from).collect()
    }

    /// The membership of a signed-in identity in this tenant, if any.
    pub async fn member_by_identity(&self, identity: Uuid) -> Result<Option<Member>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let m = member_where(&mut tx, "identity_id = $1", &identity.to_string()).await?;
        tx.commit().await?;
        Ok(m)
    }

    pub async fn get_member(&self, id: Uuid) -> Result<Member, StoreError> {
        let mut tx = self.pg_tx().await?;
        let m = member_where(&mut tx, "id = $1", &id.to_string()).await?;
        tx.commit().await?;
        m.ok_or(StoreError::NotFound("member"))
    }

    /// Changes a member; grants on projects they lose are revoked.
    pub async fn update_member(&self, id: Uuid, p: &MemberPatch) -> Result<Member, StoreError> {
        if let Some(projects) = &p.projects {
            self.check_projects(projects).await?;
        }
        let mut tx = self.pg_tx().await?;
        let mut m = member_where(&mut tx, "id = $1", &id.to_string())
            .await?
            .ok_or(StoreError::NotFound("member"))?;
        if let Some(r) = p.role {
            m.role = r;
        }
        if let Some(projects) = &p.projects {
            m.projects = projects.clone();
        }
        sqlx::query("UPDATE tenant_members SET role = $1, projects = $2 WHERE id = $3")
            .bind(m.role.as_str())
            .bind(m.projects.as_ref().map(to_json))
            .bind(id.to_string())
            .execute(&mut *tx)
            .await?;
        revoke_out_of_reach(&mut tx, &m).await?;
        tx.commit().await?;
        Ok(m)
    }

    /// Removes a member, ending their sessions and grants in this tenant.
    pub async fn remove_member(&self, id: Uuid) -> Result<Member, StoreError> {
        let mut tx = self.pg_tx().await?;
        let m = delete_member(&mut tx, id).await?;
        tx.commit().await?;
        Ok(m)
    }

    /// The membership for a signed-in identity: by link, else by IdP
    /// subject (only when the identity is from `subject_issuer`, the
    /// operator's IdP; embed identities never match subject rows), else by
    /// `verified_email`, the email this sign-in's provider verified. A
    /// match is linked.
    pub async fn member_for_identity(
        &self,
        identity: &Identity,
        subject_issuer: Option<&str>,
        verified_email: Option<&str>,
    ) -> Result<Option<Member>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let id = identity.id.to_string();
        if let Some(m) = member_where(&mut tx, "identity_id = $1", &id).await? {
            tx.commit().await?;
            return Ok(Some(m));
        }
        let mut found = None;
        if subject_issuer == Some(identity.issuer.as_str()) {
            found = member_where(
                &mut tx,
                "subject = $1 AND identity_id IS NULL",
                &identity.subject,
            )
            .await?;
        }
        if found.is_none() {
            if let Some(email) = verified_email {
                found = member_where(
                    &mut tx,
                    "lower(email) = lower($1) AND identity_id IS NULL",
                    email,
                )
                .await?;
            }
        }
        let Some(mut m) = found else {
            tx.commit().await?;
            return Ok(None);
        };
        sqlx::query("UPDATE tenant_members SET identity_id = $1 WHERE id = $2")
            .bind(&id)
            .bind(m.id.to_string())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        m.identity_id = Some(identity.id);
        Ok(Some(m))
    }

    /// Adds or updates the membership for `identity` directly (embed
    /// sessions that carry a role).
    pub async fn put_identity_member(
        &self,
        identity: &Identity,
        role: MemberRole,
        by: &str,
    ) -> Result<Member, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row = sqlx::query_as::<_, MemberRow>(&format!(
            "INSERT INTO tenant_members (id, identity_id, email, role, created_at, created_by) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (tenant_id, identity_id) DO UPDATE SET role = EXCLUDED.role \
             RETURNING {MEMBER_COLUMNS}"
        ))
        .bind(Uuid::new_v4().to_string())
        .bind(identity.id.to_string())
        .bind(Option::<String>::None)
        .bind(role.as_str())
        .bind(now())
        .bind(by)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| on_unique(e, member_conflict))?;
        let m: Member = row.try_into()?;
        revoke_out_of_reach(&mut tx, &m).await?;
        tx.commit().await?;
        Ok(m)
    }

    /// Adds member `member_id`, bound to `identity` (a `local` identity
    /// made for it), with a password account under `login` and no
    /// password yet, in one transaction. The member has no email or
    /// subject, so no other sign-in can claim it.
    pub async fn add_local_member(
        &self,
        member_id: Uuid,
        identity: Uuid,
        login: &str,
        role: MemberRole,
        by: &str,
        contact_email: Option<&str>,
    ) -> Result<Member, StoreError> {
        let login = crate::tenant_users::validate_login(login)?;
        let mut tx = self.pg_tx().await?;
        self.claim_login(&mut tx, &login).await?;
        let m = insert_local_member(
            &mut tx,
            member_id,
            identity,
            &login,
            role,
            by,
            contact_email,
        )
        .await?;
        tx.commit().await?;
        Ok(m)
    }

    /// Starts a session: `(token, csrf)`, both shown only now.
    pub async fn create_session(&self, identity: Uuid) -> Result<(String, String), StoreError> {
        self.insert_session(identity, false).await
    }

    /// Starts a session for someone who just used a password link; like
    /// [`Self::create_session`], but [`Self::session`] reports it.
    pub async fn create_link_session(
        &self,
        identity: Uuid,
    ) -> Result<(String, String), StoreError> {
        self.insert_session(identity, true).await
    }

    /// [`Self::create_session`] for someone whose password was checked a
    /// moment ago: `None` when it isn't the one behind `proof`
    /// ([`password_proof`]) any more. A password change waits for this or
    /// is seen by it, so it always ends or prevents the session.
    pub async fn create_session_for_password(
        &self,
        identity: Uuid,
        member_id: Uuid,
        proof: &str,
    ) -> Result<Option<(String, String)>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let hash: Option<Option<String>> = sqlx::query_scalar(
            "SELECT password_hash FROM local_accounts WHERE member_id = $1 FOR SHARE",
        )
        .bind(member_id.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        if hash.flatten().map(|h| password_proof(&h)).as_deref() != Some(proof) {
            return Ok(None);
        }
        let made = insert_session(&mut tx, identity, false).await?;
        tx.commit().await?;
        Ok(Some(made))
    }

    async fn insert_session(
        &self,
        identity: Uuid,
        from_link: bool,
    ) -> Result<(String, String), StoreError> {
        let mut tx = self.pg_tx().await?;
        let made = insert_session(&mut tx, identity, from_link).await?;
        tx.commit().await?;
        Ok(made)
    }

    /// The live session for `token` with its person, membership, CSRF
    /// token and whether a password link started it, or `None` (unknown,
    /// expired, or no longer a member).
    pub async fn session(
        &self,
        token: &str,
    ) -> Result<Option<(Identity, Member, String, bool)>, StoreError> {
        self.session_for(token, true).await
    }

    /// [`session`](Self::session); only an `active` request keeps an idle
    /// session alive (a page refreshing itself isn't one).
    pub async fn session_for(
        &self,
        token: &str,
        active: bool,
    ) -> Result<Option<(Identity, Member, String, bool)>, StoreError> {
        if !token.starts_with(SESSION_PREFIX) {
            return Ok(None);
        }
        #[derive(sqlx::FromRow)]
        struct Row {
            csrf: String,
            created_at: DateTime<Utc>,
            last_seen_at: DateTime<Utc>,
            from_link: bool,
            #[sqlx(flatten)]
            identity: IdentityRow,
        }
        let hash = key_hash(token);
        let mut tx = self.pg_tx().await?;
        let row = sqlx::query_as::<_, Row>(
            "SELECT s.csrf, s.created_at, s.last_seen_at, s.from_link, i.id, i.issuer, i.subject, i.email, i.name \
             FROM portal_sessions s JOIN identities i ON i.id = s.identity_id \
             WHERE s.token_hash = $1",
        )
        .bind(&hash)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let ts = now();
        if ts - row.created_at > Duration::days(SESSION_MAX_DAYS)
            || ts - row.last_seen_at > Duration::hours(SESSION_IDLE_HOURS)
        {
            sqlx::query("DELETE FROM portal_sessions WHERE token_hash = $1")
                .bind(&hash)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(None);
        }
        let identity = Identity::try_from(row.identity)?;
        let Some(member) =
            member_where(&mut tx, "identity_id = $1", &identity.id.to_string()).await?
        else {
            tx.commit().await?;
            return Ok(None);
        };
        if active && ts - row.last_seen_at > Duration::seconds(TOUCH_SECS) {
            sqlx::query("UPDATE portal_sessions SET last_seen_at = $1 WHERE token_hash = $2")
                .bind(ts)
                .bind(&hash)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(Some((identity, member, row.csrf, row.from_link)))
    }

    pub async fn delete_session(&self, token: &str) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        sqlx::query("DELETE FROM portal_sessions WHERE token_hash = $1")
            .bind(key_hash(token))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Ends every session of `identity` in this tenant; how many there were.
    pub async fn delete_sessions_of(&self, identity: Uuid) -> Result<u64, StoreError> {
        let mut tx = self.pg_tx().await?;
        let n = sqlx::query("DELETE FROM portal_sessions WHERE identity_id = $1")
            .bind(identity.to_string())
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(n)
    }

    /// Stores a one-time value of `kind`; returns its id (shown only now).
    pub async fn put_pending(
        &self,
        kind: &str,
        data: &Value,
        ttl: Duration,
    ) -> Result<String, StoreError> {
        let id = random_secret("");
        let mut tx = self.pg_tx().await?;
        sqlx::query(
            "INSERT INTO oauth_pending (id_hash, kind, data, expires_at) VALUES ($1, $2, $3, $4)",
        )
        .bind(key_hash(&id))
        .bind(kind)
        .bind(data.to_string())
        .bind(now() + ttl)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    /// Takes a one-time value: the second take, an expired one or one of
    /// another kind gives `None`.
    pub async fn take_pending(&self, kind: &str, id: &str) -> Result<Option<Value>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row: Option<(String, DateTime<Utc>)> = sqlx::query_as(
            "DELETE FROM oauth_pending WHERE id_hash = $1 AND kind = $2 RETURNING data, expires_at",
        )
        .bind(key_hash(id))
        .bind(kind)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        match row {
            Some((data, exp)) if exp > now() => Ok(Some(from_json(&data, "pending value")?)),
            _ => Ok(None),
        }
    }

    /// Reads a pending value without taking it (a consent page shown again).
    pub async fn peek_pending(&self, kind: &str, id: &str) -> Result<Option<Value>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT data FROM oauth_pending WHERE id_hash = $1 AND kind = $2 AND expires_at > $3",
        )
        .bind(key_hash(id))
        .bind(kind)
        .bind(now())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(|(d,)| from_json(&d, "pending value")).transpose()
    }
}

impl OperatorStore {
    /// Records a sign-in: creates the identity or refreshes its profile.
    pub async fn upsert_identity(
        &self,
        issuer: &str,
        subject: &str,
        email: Option<&str>,
        name: Option<&str>,
    ) -> Result<Identity, StoreError> {
        let ts = now();
        sqlx::query_as::<_, IdentityRow>(&format!(
            "INSERT INTO identities (id, issuer, subject, email, name, created_at, last_login_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $6) \
             ON CONFLICT (issuer, subject) DO UPDATE SET \
             email = COALESCE(EXCLUDED.email, identities.email), \
             name = COALESCE(EXCLUDED.name, identities.name), last_login_at = EXCLUDED.last_login_at \
             RETURNING {IDENTITY_COLUMNS}"
        ))
        .bind(Uuid::new_v4().to_string())
        .bind(issuer)
        .bind(subject)
        .bind(email)
        .bind(name)
        .bind(ts)
        .fetch_one(self.pool())
        .await?
        .try_into()
    }

    pub async fn get_identity(&self, id: Uuid) -> Result<Identity, StoreError> {
        sqlx::query_as::<_, IdentityRow>(&format!(
            "SELECT {IDENTITY_COLUMNS} FROM identities WHERE id = $1"
        ))
        .bind(id.to_string())
        .fetch_optional(self.pool())
        .await?
        .ok_or(StoreError::NotFound("identity"))?
        .try_into()
    }

    /// Takes a one-time value whatever its tenant (the base-domain
    /// sign-in callback, which doesn't know the tenant yet).
    pub async fn take_pending_any(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<(TenantId, Value)>, StoreError> {
        let row: Option<(String, String, DateTime<Utc>)> = sqlx::query_as(
            "DELETE FROM oauth_pending WHERE id_hash = $1 AND kind = $2 \
             RETURNING tenant_id, data, expires_at",
        )
        .bind(key_hash(id))
        .bind(kind)
        .fetch_optional(self.pool())
        .await?;
        match row {
            Some((t, data, exp)) if exp > now() => Ok(Some((
                TenantId(parse_id(&t)?),
                from_json(&data, "pending value")?,
            ))),
            _ => Ok(None),
        }
    }

    /// Appends to the admin audit log. Never pass secret values.
    pub async fn record_audit(
        &self,
        actor: &str,
        action: &str,
        tenant: Option<TenantId>,
        target: Option<&str>,
        details: &Value,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO admin_audit (id, at, actor, action, tenant_id, target, details) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(Utc::now())
        .bind(actor)
        .bind(action)
        .bind(tenant.map(|t| t.0.to_string()))
        .bind(target)
        .bind(details.to_string())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Newest first, at most `limit` (capped at [`MAX_ADMIN_AUDIT_PAGE`]).
    pub async fn list_audit(
        &self,
        tenant: Option<TenantId>,
        limit: i64,
    ) -> Result<Vec<AdminAuditEntry>, StoreError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: String,
            at: DateTime<Utc>,
            actor: String,
            action: String,
            tenant_id: Option<String>,
            target: Option<String>,
            details: String,
        }
        let rows = sqlx::query_as::<_, Row>(
            "SELECT id, at, actor, action, tenant_id, target, details FROM admin_audit \
             WHERE ($1::text IS NULL OR tenant_id = $1) ORDER BY at DESC, id LIMIT $2",
        )
        .bind(tenant.map(|t| t.0.to_string()))
        .bind(limit.clamp(1, MAX_ADMIN_AUDIT_PAGE))
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok(AdminAuditEntry {
                    id: parse_id(&r.id)?,
                    at: r.at,
                    actor: r.actor,
                    action: r.action,
                    tenant_id: r
                        .tenant_id
                        .as_deref()
                        .map(parse_id)
                        .transpose()?
                        .map(TenantId),
                    target: r.target,
                    details: from_json(&r.details, "audit details")?,
                })
            })
            .collect()
    }

    /// Deletes expired one-time values and sessions past their lifetime.
    pub async fn purge_expired_people(&self) -> Result<u64, StoreError> {
        let ts = now();
        let a = sqlx::query("DELETE FROM oauth_pending WHERE expires_at < $1")
            .bind(ts)
            .execute(self.pool())
            .await?
            .rows_affected();
        let b =
            sqlx::query("DELETE FROM portal_sessions WHERE created_at < $1 OR last_seen_at < $2")
                .bind(ts - Duration::days(SESSION_MAX_DAYS))
                .bind(ts - Duration::hours(SESSION_IDLE_HOURS))
                .execute(self.pool())
                .await?
                .rows_affected();
        Ok(a + b)
    }
}
