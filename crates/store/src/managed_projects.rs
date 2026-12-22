//! Published home projects. A source's project row serializes releases,
//! deletion and assignment, including before its first template exists.

use forge_core::{
    AuthConfig, DbConnection, PromptDef, ResourceDef, TemplateVersion, TenantId, ToolDef,
};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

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

pub struct Definitions {
    pub auths: Vec<AuthConfig>,
    pub conns: Vec<DbConnection>,
    pub tools: Vec<ToolDef>,
    pub resources: Vec<ResourceDef>,
    pub prompts: Vec<PromptDef>,
}

impl TenantStore {
    pub async fn managed_source(&self, project: Uuid) -> Result<Option<Uuid>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let id: Option<String> = sqlx::query_scalar(
            "SELECT managed_source_id FROM template_instances WHERE project_id = $1 AND managed_source_id IS NOT NULL")
            .bind(project.to_string()).fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        id.as_deref().map(parse_id).transpose()
    }
}

impl OperatorStore {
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
