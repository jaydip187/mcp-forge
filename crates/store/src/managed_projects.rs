//! Published home projects. A source's project row serializes releases,
//! deletion and assignment, including before its first template exists.

use std::collections::HashMap;

use forge_core::{
    AuthConfig, DbConnection, Project, ProjectInput, ProjectSettings, PromptDef, ResourceDef,
    SecretOwner, TemplateVersion, TenantId, ToolDef,
};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::secret_owners::{OwnerChange, SaveOwners};
use crate::{
    auth, connections, context, now, parse_id, templates, tools, OperatorStore, StoreError,
    TenantStore,
};

pub struct SourceLock {
    tx: Transaction<'static, Postgres>,
    home: TenantId,
    source: Uuid,
    name: String,
    pub latest: Option<TemplateVersion>,
}

/// A home project that can be shared, with its latest release.
pub struct SharedProject {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub version: Option<i32>,
    pub document: Option<String>,
    /// The asked-about tenant already has it.
    pub assigned: bool,
}

/// Which assignments to look at.
#[derive(Debug, Clone, Copy)]
pub enum Links {
    OfSource(Uuid),
    InTenant(TenantId),
}

/// One tenant's assignment of a shared project.
#[derive(sqlx::FromRow)]
pub struct Link {
    pub tenant: String,
    #[sqlx(try_from = "String")]
    pub project_id: LinkId,
    #[sqlx(try_from = "String")]
    pub source_id: LinkId,
    #[sqlx(try_from = "String")]
    pub template_id: LinkId,
    pub version: i32,
    pub latest: i32,
    /// The report of the last attempt, when that was a failed move to `latest`.
    pub failure: Option<String>,
    /// Tools a missing secret holds off.
    pub held: Vec<String>,
    /// Names it needs and the tenant has to set.
    pub missing_secrets: Vec<String>,
    /// Names it needs and the operator has to set.
    pub missing_operator_secrets: Vec<String>,
}

/// A stored id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkId(pub Uuid);

impl TryFrom<String> for LinkId {
    type Error = StoreError;
    fn try_from(s: String) -> Result<Self, StoreError> {
        parse_id(&s).map(Self)
    }
}

pub struct Definitions {
    pub auths: Vec<AuthConfig>,
    pub conns: Vec<DbConnection>,
    pub tools: Vec<ToolDef>,
    pub resources: Vec<ResourceDef>,
    pub prompts: Vec<PromptDef>,
}

/// Makes an empty project in the caller's transaction.
async fn insert_project(
    conn: &mut PgConnection,
    input: &ProjectInput,
) -> Result<Project, StoreError> {
    let (name, slug) = input.validate()?;
    let ts = now();
    let project = Project {
        id: Uuid::new_v4(),
        name,
        slug,
        settings: ProjectSettings::default(),
        created_at: ts,
        updated_at: ts,
    };
    sqlx::query(
        "INSERT INTO projects (id, name, slug, settings, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5)",
    )
    .bind(project.id.to_string())
    .bind(&project.name)
    .bind(&project.slug)
    .bind(crate::to_json(&project.settings))
    .bind(ts)
    .execute(conn)
    .await
    .map_err(|e| {
        crate::on_unique(e, || {
            format!("a project with slug `{}` already exists", project.slug)
        })
    })?;
    Ok(project)
}

impl TenantStore {
    /// Makes an empty project that has its secret `owners` from the start.
    pub async fn create_project_with_owners(
        &self,
        input: &ProjectInput,
        owners: OwnerChange,
    ) -> Result<Project, StoreError> {
        let mut tx = self.pg_tx().await?;
        let project = insert_project(&mut tx, input).await?;
        tx.save_owners(project.id, owners).await?;
        tx.commit().await?;
        Ok(project)
    }

    pub async fn managed_source(&self, project: Uuid) -> Result<Option<Uuid>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let id: Option<String> = sqlx::query_scalar(
            "SELECT managed_source_id FROM template_instances WHERE project_id = $1 AND managed_source_id IS NOT NULL")
            .bind(project.to_string()).fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        id.as_deref().map(parse_id).transpose()
    }

    /// Makes a project linked to `source`, in one step. It starts at version
    /// 0, before every release, so if its first sync never finishes the
    /// rollout catch-up completes it. A choice of secret `owners` is there
    /// from the start, so whoever syncs it first goes by it.
    pub async fn create_linked_project(
        &self,
        input: &ProjectInput,
        template: Uuid,
        source: Uuid,
        owners: Option<OwnerChange>,
    ) -> Result<Project, StoreError> {
        let mut tx = self.pg_tx().await?;
        let project = insert_project(&mut tx, input).await?;
        if let Some(change) = owners {
            tx.save_owners(project.id, change).await?;
        }
        sqlx::query(
            "INSERT INTO template_instances (id, project_id, template_id, version, variables, \
             rollout, keep_removed, created_at, updated_at, managed_source_id) \
             VALUES ($1, $2, $3, 0, '{}', 'auto', false, $4, $4, $5)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(project.id.to_string())
        .bind(template.to_string())
        .bind(project.created_at)
        .bind(source.to_string())
        .execute(&mut *tx)
        .await
        .map_err(|e| crate::on_unique(e, || "this tenant already has the shared project".into()))?;
        tx.commit().await?;
        Ok(project)
    }

    /// Tool id → the `enabled` it goes back to once its secret is set, for
    /// the tools of a linked project a missing secret holds off.
    pub async fn setup_preferences(
        &self,
        project: Uuid,
    ) -> Result<HashMap<Uuid, bool>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let found = setup_preferences(&mut tx, &project.to_string()).await?;
        tx.commit().await?;
        Ok(found)
    }

    /// Changes one tool of a linked project that is still on `version`.
    /// `edit` sees the tenant's choice of `enabled`; while a secret is
    /// missing that choice is saved and the tool stays off.
    pub async fn edit_linked_tool(
        &self,
        project: Uuid,
        id: Uuid,
        version: i32,
        edit: impl FnOnce(&mut ToolDef) -> Result<(), StoreError>,
    ) -> Result<ToolDef, StoreError> {
        let mut tx = self.pg_tx().await?;
        let current: Option<i32> = sqlx::query_scalar(
            "SELECT version FROM template_instances \
             WHERE project_id = $1 AND managed_source_id IS NOT NULL FOR UPDATE",
        )
        .bind(project.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        match current {
            None => return Err(StoreError::NotFound("linked project")),
            Some(v) if v != version => {
                return Err(StoreError::Conflict(crate::STALE_INSTANCE.into()))
            }
            Some(_) => {}
        }
        let mut tool: ToolDef = sqlx::query_as::<_, tools::ToolRow>(&format!(
            "SELECT {} FROM tools WHERE project_id = $1 AND id = $2",
            tools::COLUMNS
        ))
        .bind(project.to_string())
        .bind(id.to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("tool"))?
        .try_into()?;
        let held = setup_preferences(&mut tx, &project.to_string())
            .await?
            .get(&id)
            .copied();
        tool.enabled = held.unwrap_or(tool.enabled);
        edit(&mut tool)?;
        tool.input().validate()?;
        if held.is_some() {
            set_setup_preference(&mut tx, id, Some(tool.enabled)).await?;
            tool.enabled = false;
        }
        tool.updated_at = now();
        write_tool!(&mut *tx, &tool);
        tx.commit().await?;
        Ok(tool)
    }

    /// Turns off the tools of a linked project whose secret isn't set,
    /// keeping the tenant's choice. Never turns one on.
    pub async fn hold_tools_without_secret(&self, project: Uuid) -> Result<(), StoreError> {
        let mut tx = self.pg_tx().await?;
        sqlx::query("SELECT 1 FROM template_instances WHERE project_id = $1 FOR UPDATE")
            .bind(project.to_string())
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE tools SET setup_enabled = enabled, enabled = false, updated_at = $2 \
             WHERE project_id = $1 AND setup_enabled IS NULL AND EXISTS ( \
               SELECT 1 FROM ( \
                 SELECT secret_ref AS ref FROM auth_configs WHERE id = tools.auth_ref \
                 UNION ALL SELECT dsn_ref FROM db_connections WHERE id = tools.connection_ref \
               ) used WHERE used.ref LIKE 'sealed:%' \
                 AND NOT project_secret_set($3, $1, substr(used.ref, 8)))",
        )
        .bind(project.to_string())
        .bind(now())
        .bind(self.tenant.0.to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

pub(crate) async fn setup_preferences(
    conn: &mut PgConnection,
    project: &str,
) -> Result<HashMap<Uuid, bool>, StoreError> {
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT id, setup_enabled FROM tools WHERE project_id = $1 AND setup_enabled IS NOT NULL",
    )
    .bind(project)
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|(id, on)| Ok((parse_id(&id)?, on)))
        .collect()
}

pub(crate) async fn set_setup_preference(
    conn: &mut PgConnection,
    tool: Uuid,
    enabled: Option<bool>,
) -> Result<(), StoreError> {
    sqlx::query("UPDATE tools SET setup_enabled = $1 WHERE id = $2")
        .bind(enabled)
        .bind(tool.to_string())
        .execute(conn)
        .await?;
    Ok(())
}

/// The SQL array of the names project `i` refers to, that `owner` manages and
/// hasn't set.
fn missing_names(owner: SecretOwner) -> String {
    format!(
        "ARRAY(SELECT DISTINCT substr(r.ref, 8) FROM ( \
             SELECT a.secret_ref AS ref FROM auth_configs a \
             WHERE a.tenant_id = i.tenant_id AND a.project_id = i.project_id \
             UNION SELECT c.dsn_ref FROM db_connections c \
             WHERE c.tenant_id = i.tenant_id AND c.project_id = i.project_id) r \
           WHERE r.ref LIKE 'sealed:%' \
             AND project_secret_owner(i.project_id, substr(r.ref, 8)) = '{}' \
             AND NOT project_secret_set(i.tenant_id, i.project_id, substr(r.ref, 8)) \
           ORDER BY 1)",
        owner.as_str()
    )
}

impl OperatorStore {
    /// The home tenant's projects; `tenant` marks the ones it already has.
    pub async fn shared_projects(
        &self,
        home: TenantId,
        tenant: Option<TenantId>,
    ) -> Result<Vec<SharedProject>, StoreError> {
        type Row = (String, String, String, Option<i32>, Option<String>, bool);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT p.id, p.name, p.slug, v.version, v.document, EXISTS ( \
               SELECT 1 FROM template_instances i \
               WHERE i.managed_source_id = p.id AND i.tenant_id = $2) \
             FROM projects p \
             LEFT JOIN templates t ON t.home_tenant_id = p.tenant_id AND t.managed_source_id = p.id \
             LEFT JOIN LATERAL ( \
               SELECT version, document FROM template_versions \
               WHERE template_id = t.id AND status = 'published' \
               ORDER BY version DESC LIMIT 1) v ON true \
             WHERE p.tenant_id = $1 ORDER BY lower(p.name), p.slug",
        )
        .bind(home.0.to_string())
        .bind(tenant.map(|t| t.0.to_string()))
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|(id, name, slug, version, document, assigned)| {
                Ok(SharedProject {
                    id: parse_id(&id)?,
                    name,
                    slug,
                    version,
                    document,
                    assigned,
                })
            })
            .collect()
    }

    /// Assignments with what their status is worked out from, by tenant.
    pub async fn links(&self, which: Links) -> Result<Vec<Link>, StoreError> {
        let (column, id) = match which {
            Links::OfSource(id) => ("i.managed_source_id", id.to_string()),
            Links::InTenant(t) => ("i.tenant_id", t.0.to_string()),
        };
        Ok(sqlx::query_as::<_, Link>(&format!(
            "SELECT t.slug AS tenant, i.project_id, i.managed_source_id AS source_id, \
               i.template_id, i.version, l.latest, \
               CASE WHEN NOT u.ok AND u.to_version = l.latest THEN u.report END AS failure, \
               ARRAY(SELECT x.name FROM tools x WHERE x.tenant_id = i.tenant_id \
                 AND x.project_id = i.project_id AND x.setup_enabled IS NOT NULL \
                 ORDER BY x.name) AS held, \
               {tenants} AS missing_secrets, \
               {operators} AS missing_operator_secrets \
             FROM template_instances i \
             JOIN tenants t ON t.id = i.tenant_id \
             JOIN LATERAL (SELECT max(version) AS latest FROM template_versions \
               WHERE template_id = i.template_id AND status = 'published') l ON true \
             LEFT JOIN LATERAL (SELECT ok, to_version, report FROM instance_updates \
               WHERE instance_id = i.id ORDER BY at DESC, id LIMIT 1) u ON true \
             WHERE i.managed_source_id IS NOT NULL AND {column} = $1 ORDER BY t.slug, i.created_at",
            tenants = missing_names(SecretOwner::Tenant),
            operators = missing_names(SecretOwner::Operator),
        ))
        .bind(id)
        .fetch_all(self.pool())
        .await?)
    }

    pub async fn lock_source(
        &self,
        home: TenantId,
        source: Uuid,
    ) -> Result<SourceLock, StoreError> {
        let mut tx = self.pool().begin().await?;
        let name = sqlx::query_scalar(
            "SELECT name FROM projects WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(home.0.to_string())
        .bind(source.to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("project"))?;
        // Read after acquiring the lock, so a waiting publisher sees its
        // predecessor's committed version even on first publication.
        let latest = sqlx::query_as::<_, templates::VersionRow>(&format!(
            "SELECT {} FROM template_versions WHERE template_id = (
             SELECT id FROM templates WHERE home_tenant_id = $1 AND managed_source_id = $2
             ) AND status = 'published' ORDER BY version DESC LIMIT 1",
            templates::VERSION_COLUMNS
        ))
        .bind(home.0.to_string())
        .bind(source.to_string())
        .fetch_optional(&mut *tx)
        .await?
        .map(TemplateVersion::try_from)
        .transpose()?;
        Ok(SourceLock {
            tx,
            home,
            source,
            name,
            latest,
        })
    }
}

impl SourceLock {
    pub async fn accepted_version(&mut self, revision: &str) -> Result<Option<i32>, StoreError> {
        let Some(latest) = &self.latest else {
            return Ok(None);
        };
        Ok(sqlx::query_scalar("SELECT version FROM template_versions WHERE template_id = $1 AND accepted_revision = $2")
            .bind(latest.template_id.to_string()).bind(revision)
            .fetch_optional(&mut *self.tx).await?)
    }

    /// The project lock blocks new rows (each child FK takes KEY SHARE).
    /// Hold the definition rows through commit to exclude edits and deletes.
    pub async fn definitions(&mut self) -> Result<Definitions, StoreError> {
        macro_rules! rows {
            ($table:literal, $row:ty, $cols:expr) => {
                sqlx::query_as::<_, $row>(&format!(
                    "SELECT {} FROM {} WHERE tenant_id = $1 AND project_id = $2 ORDER BY id FOR SHARE", $cols, $table
                ))
                .bind(self.home.0.to_string()).bind(self.source.to_string())
                .fetch_all(&mut *self.tx).await?
                .into_iter().map(TryInto::try_into).collect::<Result<Vec<_>,StoreError>>()?
            }
        }
        Ok(Definitions {
            auths: rows!("auth_configs", auth::AuthRow, auth::COLUMNS),
            conns: rows!("db_connections", connections::ConnRow, connections::COLUMNS),
            tools: rows!("tools", tools::ToolRow, tools::COLUMNS),
            resources: rows!("resources", context::ResourceRow, context::RESOURCE_COLUMNS),
            prompts: rows!("prompts", context::PromptRow, context::PROMPT_COLUMNS),
        })
    }

    /// Tenant slugs and override field names only. Values stay local.
    pub async fn targets(
        &mut self,
    ) -> Result<Vec<(String, Option<String>, Vec<String>)>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT t.slug, x.source::jsonb->>'key',
             ARRAY(SELECT jsonb_array_elements_text(x.overrides::jsonb->'fields'))
             FROM template_instances i JOIN tenants t ON t.id = i.tenant_id
             LEFT JOIN tools x ON x.tenant_id = i.tenant_id AND x.project_id = i.project_id
               AND x.source::jsonb->>'template_id' = i.template_id
               AND x.overrides::jsonb->'fields' <> '[]'::jsonb
             WHERE i.managed_source_id = $1 ORDER BY t.slug",
        )
        .bind(self.source.to_string())
        .fetch_all(&mut *self.tx)
        .await?)
    }

    pub async fn publish(
        mut self,
        revision: &str,
        document: &str,
    ) -> Result<(Uuid, i32), StoreError> {
        let ts = now();
        let (id, version) = match self.latest {
            Some(v) => (v.template_id, v.version + 1),
            None => {
                let id = Uuid::new_v4();
                sqlx::query("INSERT INTO templates (id, slug, name, rollout, home_tenant_id, managed_source_id, created_at, updated_at)
                             VALUES ($1, $2, $3, 'auto', $4, $5, $6, $6)")
                    .bind(id.to_string()).bind(format!("shared-{}", id.simple())).bind(self.name)
                    .bind(self.home.0.to_string()).bind(self.source.to_string()).bind(ts)
                    .execute(&mut *self.tx).await?;
                (id, 1)
            }
        };
        sqlx::query("INSERT INTO template_versions (template_id, version, status, document, accepted_revision, created_at, published_at)
                     VALUES ($1, $2, 'published', $3, $4, $5, $5)")
            .bind(id.to_string()).bind(version).bind(document).bind(revision).bind(ts)
            .execute(&mut *self.tx).await?;
        self.tx.commit().await?;
        Ok((id, version))
    }
}
