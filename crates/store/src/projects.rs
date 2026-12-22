use crate::tenant::TenantStore;
use chrono::{DateTime, Utc};
use forge_core::{Project, ProjectInput, ProjectSettings};
use uuid::Uuid;

use crate::{from_json, now, on_unique, parse_id, to_json, StoreError};

#[derive(sqlx::FromRow)]
struct ProjectRow {
    id: String,
    name: String,
    slug: String,
    settings: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TryFrom<ProjectRow> for Project {
    type Error = StoreError;
    fn try_from(r: ProjectRow) -> Result<Self, StoreError> {
        Ok(Project {
            id: parse_id(&r.id)?,
            name: r.name,
            slug: r.slug,
            settings: from_json(&r.settings, "project settings")?,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

const COLUMNS: &str = "id, name, slug, settings, created_at, updated_at";

fn slug_taken(slug: &str) -> impl FnOnce() -> String + '_ {
    move || format!("a project with slug `{slug}` already exists")
}

const FINGERPRINT_SQLITE: &str = "SELECT COALESCE((SELECT updated_at FROM projects WHERE id = $1), '') || '|' ||
        COALESCE((SELECT GROUP_CONCAT(k, ',') FROM (
            SELECT 't' || id || ':' || updated_at AS k FROM tools WHERE project_id = $1
            UNION ALL SELECT 'a' || id || ':' || updated_at FROM auth_configs WHERE project_id = $1
            UNION ALL SELECT 'c' || id || ':' || updated_at FROM db_connections WHERE project_id = $1
            UNION ALL SELECT 'r' || id || ':' || updated_at FROM resources WHERE project_id = $1
            UNION ALL SELECT 'p' || id || ':' || updated_at FROM prompts WHERE project_id = $1
            UNION ALL SELECT 's' || id || ':' || COALESCE(updated_at, created_at) FROM specs WHERE project_id = $1
            ORDER BY 1)), '')";

const FINGERPRINT_PG: &str = "SELECT COALESCE((SELECT updated_at::text FROM projects WHERE id = $1), '') || '|' ||
        COALESCE((SELECT string_agg(k, ',' ORDER BY k) FROM (
            SELECT 't' || id || ':' || updated_at::text AS k FROM tools WHERE project_id = $1
            UNION ALL SELECT 'a' || id || ':' || updated_at::text FROM auth_configs WHERE project_id = $1
            UNION ALL SELECT 'c' || id || ':' || updated_at::text FROM db_connections WHERE project_id = $1
            UNION ALL SELECT 'r' || id || ':' || updated_at::text FROM resources WHERE project_id = $1
            UNION ALL SELECT 'p' || id || ':' || updated_at::text FROM prompts WHERE project_id = $1
            UNION ALL SELECT 's' || id || ':' || COALESCE(updated_at, created_at)::text FROM specs WHERE project_id = $1
            ) f), '')";

impl TenantStore {
    pub async fn create_project(&self, input: &ProjectInput) -> Result<Project, StoreError> {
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
        with_db!(self, |conn| {
            sqlx::query(
            "INSERT INTO projects (id, name, slug, settings, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(project.id.to_string())
        .bind(&project.name)
        .bind(&project.slug)
        .bind(to_json(&project.settings))
        .bind(project.created_at)
        .bind(project.updated_at)
        .execute(&mut *conn)
        .await
        .map_err(|e| on_unique(e, slug_taken(&project.slug)))?.rows_affected()
        });
        Ok(project)
    }

    pub async fn list_projects(&self) -> Result<Vec<Project>, StoreError> {
        with_db!(self, |conn| sqlx::query_as::<_, ProjectRow>(&format!(
            "SELECT {COLUMNS} FROM projects ORDER BY lower(name), slug"
        ))
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(Project::try_from)
        .collect())
    }

    pub async fn get_project(&self, id: Uuid) -> Result<Project, StoreError> {
        with_db!(self, |conn| sqlx::query_as::<_, ProjectRow>(&format!(
            "SELECT {COLUMNS} FROM projects WHERE id = $1"
        ))
        .bind(id.to_string())
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::NotFound("project"))?
        .try_into())
    }

    pub async fn get_project_by_slug(&self, slug: &str) -> Result<Project, StoreError> {
        with_db!(self, |conn| sqlx::query_as::<_, ProjectRow>(&format!(
            "SELECT {COLUMNS} FROM projects WHERE slug = $1"
        ))
        .bind(slug)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::NotFound("project"))?
        .try_into())
    }

    /// Replaces name and slug. An omitted slug keeps the current one, so
    /// renaming never silently moves the project's MCP URL.
    pub async fn update_project(
        &self,
        id: Uuid,
        input: &ProjectInput,
    ) -> Result<Project, StoreError> {
        let mut project = self.get_project(id).await?;
        let input = ProjectInput {
            name: input.name.clone(),
            slug: Some(input.slug.clone().unwrap_or(project.slug.clone())),
        };
        let (name, slug) = input.validate()?;
        project.name = name;
        project.slug = slug;
        project.updated_at = now();
        with_db!(self, |conn| sqlx::query(
            "UPDATE projects SET name = $1, slug = $2, updated_at = $3 WHERE id = $4"
        )
        .bind(&project.name)
        .bind(&project.slug)
        .bind(project.updated_at)
        .bind(id.to_string())
        .execute(&mut *conn)
        .await
        .map_err(|e| on_unique(e, slug_taken(&project.slug)))?
        .rows_affected());
        Ok(project)
    }

    /// Replaces the project's curation and shaping settings.
    pub async fn update_project_settings(
        &self,
        id: Uuid,
        settings: &ProjectSettings,
    ) -> Result<Project, StoreError> {
        settings.validate()?;
        let mut project = self.get_project(id).await?;
        project.settings = settings.clone();
        project.updated_at = now();
        with_db!(self, |conn| sqlx::query(
            "UPDATE projects SET settings = $1, updated_at = $2 WHERE id = $3"
        )
        .bind(to_json(&project.settings))
        .bind(project.updated_at)
        .bind(id.to_string())
        .execute(&mut *conn)
        .await?
        .rows_affected());
        Ok(project)
    }

    /// Changes whenever anything agents see in the project changes: its
    /// settings and name, tools, auth configs, connections, resources,
    /// prompts and specs (rows added, edited or deleted). Cheap enough to
    /// poll: one indexed query.
    pub async fn project_fingerprint(&self, project_id: Uuid) -> Result<String, StoreError> {
        let (fp,): (String,) = with_db!(self, |conn| {
            // Same query; Postgres needs text casts and string_agg.
            let sql = if PG {
                FINGERPRINT_PG
            } else {
                FINGERPRINT_SQLITE
            };
            sqlx::query_as(sql)
                .bind(project_id.to_string())
                .fetch_one(&mut *conn)
                .await?
        });
        Ok(fp)
    }

    /// Deletes the project and, by cascade, its tools and auth configs.
    pub async fn delete_project(&self, id: Uuid) -> Result<(), StoreError> {
        let done = with_db!(self, |conn| sqlx::query(
            "DELETE FROM projects WHERE id = $1"
        )
        .bind(id.to_string())
        .execute(&mut *conn)
        .await
        .map_err(|err| match &err {
            sqlx::Error::Database(db)
                if PG
                    && db.is_foreign_key_violation()
                    && matches!(
                        db.constraint(),
                        Some(
                            "template_instances_template_id_fkey"
                                | "template_instances_template_id_managed_source_id_fkey"
                        )
                    ) =>
                StoreError::Conflict(
                    "remove the linked tenant projects before deleting this source".into()
                ),
            _ => StoreError::Db(err),
        })?
        .rows_affected());
        if done == 0 {
            return Err(StoreError::NotFound("project"));
        }
        Ok(())
    }

    pub(crate) async fn ensure_project(&self, id: Uuid) -> Result<(), StoreError> {
        let found: Option<(i64,)> = with_db!(self, |conn| sqlx::query_as(
            "SELECT CAST(1 AS BIGINT) FROM projects WHERE id = $1"
        )
        .bind(id.to_string())
        .fetch_optional(&mut *conn)
        .await?);
        found.map(|_| ()).ok_or(StoreError::NotFound("project"))
    }
}
