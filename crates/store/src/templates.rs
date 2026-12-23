//! Operator templates (hosted mode): templates and their versions are
//! operator-level; instances and their update history belong to a tenant.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use forge_core::{
    Instance, InstanceUpdate, Rollout, Template, TemplateVersion, TenantId, ValidationErrors,
    VersionStatus,
};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::operator::OperatorStore;
use crate::{from_json, now, on_unique, parse_id, to_json, Db, StoreError, TenantStore};

/// Create payload for a template.
#[derive(Debug, Clone)]
pub struct NewTemplate {
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub rollout: Rollout,
    pub stage: Option<forge_core::Stage>,
}

fn rollout(s: &str) -> Result<Rollout, StoreError> {
    s.parse().map_err(StoreError::Corrupt)
}

/// An instance row with its tenant's slug (staged rollouts).
#[derive(sqlx::FromRow)]
struct StagedRow {
    #[sqlx(flatten)]
    row: InstanceRow,
    tenant_slug: String,
}

#[derive(sqlx::FromRow)]
struct TemplateRow {
    id: String,
    slug: String,
    name: String,
    description: Option<String>,
    rollout: String,
    stage: Option<serde_json::Value>,
    promoted_version: Option<i32>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TryFrom<TemplateRow> for Template {
    type Error = StoreError;
    fn try_from(r: TemplateRow) -> Result<Self, StoreError> {
        Ok(Template {
            id: parse_id(&r.id)?,
            slug: r.slug,
            name: r.name,
            description: r.description,
            rollout: rollout(&r.rollout)?,
            stage: r
                .stage
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| StoreError::Corrupt(format!("template stage: {e}")))?,
            promoted_version: r.promoted_version,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

const TEMPLATE_COLUMNS: &str =
    "id, slug, name, description, rollout, stage, promoted_version, created_at, updated_at";

#[derive(sqlx::FromRow)]
pub(crate) struct VersionRow {
    template_id: String,
    version: i32,
    status: String,
    label: Option<String>,
    changelog: Option<String>,
    document: Option<String>,
    created_at: DateTime<Utc>,
    published_at: Option<DateTime<Utc>>,
}

impl TryFrom<VersionRow> for TemplateVersion {
    type Error = StoreError;
    fn try_from(r: VersionRow) -> Result<Self, StoreError> {
        Ok(TemplateVersion {
            template_id: parse_id(&r.template_id)?,
            version: r.version,
            status: match r.status.as_str() {
                "draft" => VersionStatus::Draft,
                "published" => VersionStatus::Published,
                other => return Err(StoreError::Corrupt(format!("version status {other:?}"))),
            },
            label: r.label,
            changelog: r.changelog,
            document: r.document,
            created_at: r.created_at,
            published_at: r.published_at,
        })
    }
}

pub(crate) const VERSION_COLUMNS: &str =
    "template_id, version, status, label, changelog, document, created_at, published_at";
const VERSION_LIST_COLUMNS: &str =
    "template_id, version, status, label, changelog, NULL::text AS document, created_at, published_at";

#[derive(sqlx::FromRow)]
struct InstanceRow {
    tenant_id: String,
    id: String,
    project_id: String,
    template_id: String,
    version: i32,
    variables: String,
    rollout: Option<String>,
    keep_removed: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TryFrom<InstanceRow> for Instance {
    type Error = StoreError;
    fn try_from(r: InstanceRow) -> Result<Self, StoreError> {
        Ok(Instance {
            id: parse_id(&r.id)?,
            tenant_id: TenantId(parse_id(&r.tenant_id)?),
            project_id: parse_id(&r.project_id)?,
            template_id: parse_id(&r.template_id)?,
            version: r.version,
            variables: from_json(&r.variables, "instance variables")?,
            rollout: r.rollout.as_deref().map(rollout).transpose()?,
            keep_removed: r.keep_removed,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

const INSTANCE_COLUMNS: &str = "tenant_id, id, project_id, template_id, version, variables, \
                                rollout, keep_removed, created_at, updated_at";

#[derive(sqlx::FromRow)]
struct UpdateRow {
    id: String,
    instance_id: String,
    from_version: Option<i32>,
    to_version: i32,
    ok: bool,
    report: String,
    by_name: String,
    at: DateTime<Utc>,
}

impl TryFrom<UpdateRow> for InstanceUpdate {
    type Error = StoreError;
    fn try_from(r: UpdateRow) -> Result<Self, StoreError> {
        Ok(InstanceUpdate {
            id: parse_id(&r.id)?,
            instance_id: parse_id(&r.instance_id)?,
            from_version: r.from_version,
            to_version: r.to_version,
            ok: r.ok,
            report: from_json(&r.report, "update report")?,
            by: r.by_name,
            at: r.at,
        })
    }
}

fn validate_template(t: &NewTemplate) -> Result<(), ValidationErrors> {
    let mut errs = ValidationErrors::default();
    if let Err(e) = forge_core::validate_tenant_slug(&t.slug) {
        for f in e.errors {
            errs.push("slug", f.message);
        }
    }
    let n = t.name.trim();
    if n.is_empty() || n.chars().count() > 200 {
        errs.push("name", "must be 1 to 200 characters");
    }
    errs.into_result()
}

impl OperatorStore {
    pub async fn create_template(&self, t: &NewTemplate) -> Result<Template, StoreError> {
        validate_template(t)?;
        let ts = now();
        let tpl = Template {
            id: Uuid::new_v4(),
            slug: t.slug.clone(),
            name: t.name.trim().to_owned(),
            description: t.description.clone(),
            rollout: t.rollout,
            stage: t.stage.clone(),
            promoted_version: None,
            created_at: ts,
            updated_at: ts,
        };
        sqlx::query(
            "INSERT INTO templates (id, slug, name, description, rollout, stage, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(tpl.id.to_string())
        .bind(&tpl.slug)
        .bind(&tpl.name)
        .bind(&tpl.description)
        .bind(tpl.rollout.as_str())
        .bind(
            tpl.stage
                .as_ref()
                .map(|st| serde_json::to_value(st).expect("a stage serializes")),
        )
        .bind(ts)
        .bind(ts)
        .execute(self.pool())
        .await
        .map_err(|e| on_unique(e, || "a template with this slug already exists".into()))?;
        Ok(tpl)
    }

    /// By id, or by slug.
    pub async fn get_template(&self, id_or_slug: &str) -> Result<Template, StoreError> {
        self.find_template(id_or_slug, false).await
    }

    pub async fn standalone_template(&self, id_or_slug: &str) -> Result<Template, StoreError> {
        self.find_template(id_or_slug, true).await
    }

    async fn find_template(
        &self,
        id_or_slug: &str,
        standalone: bool,
    ) -> Result<Template, StoreError> {
        let col = if Uuid::parse_str(id_or_slug).is_ok() {
            "id"
        } else {
            "slug"
        };
        sqlx::query_as::<_, TemplateRow>(&format!(
            "SELECT {TEMPLATE_COLUMNS} FROM templates WHERE {col} = $1 AND (NOT $2 OR managed_source_id IS NULL)"
        ))
        .bind(id_or_slug)
        .bind(standalone)
        .fetch_optional(self.pool())
        .await?
        .ok_or(StoreError::NotFound("template"))?
        .try_into()
    }

    pub async fn list_templates(&self) -> Result<Vec<Template>, StoreError> {
        self.templates(false).await
    }

    pub async fn standalone_templates(&self) -> Result<Vec<Template>, StoreError> {
        self.templates(true).await
    }

    async fn templates(&self, standalone: bool) -> Result<Vec<Template>, StoreError> {
        sqlx::query_as::<_, TemplateRow>(&format!(
            "SELECT {TEMPLATE_COLUMNS} FROM templates WHERE NOT $1 OR managed_source_id IS NULL ORDER BY slug"
        ))
        .bind(standalone)
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(TryInto::try_into)
        .collect()
    }

    /// Adds the next numbered version, as a draft.
    pub async fn add_version(
        &self,
        template_id: Uuid,
        document: &str,
        label: Option<&str>,
        changelog: Option<&str>,
    ) -> Result<TemplateVersion, StoreError> {
        self.get_template(&template_id.to_string()).await?;
        sqlx::query_as::<_, VersionRow>(&format!(
            "INSERT INTO template_versions (template_id, version, status, label, changelog, document, created_at) \
             SELECT $1, COALESCE(MAX(version), 0) + 1, 'draft', $2, $3, $4, $5 \
             FROM template_versions WHERE template_id = $1 \
             RETURNING {VERSION_COLUMNS}"
        ))
        .bind(template_id.to_string())
        .bind(label)
        .bind(changelog)
        .bind(document)
        .bind(now())
        .fetch_one(self.pool())
        .await
        .map_err(|e| on_unique(e, || "another version was added at the same time; try again".into()))?
        .try_into()
    }

    pub async fn get_version(
        &self,
        template_id: Uuid,
        version: i32,
    ) -> Result<TemplateVersion, StoreError> {
        sqlx::query_as::<_, VersionRow>(&format!(
            "SELECT {VERSION_COLUMNS} FROM template_versions WHERE template_id = $1 AND version = $2"
        ))
        .bind(template_id.to_string())
        .bind(version)
        .fetch_optional(self.pool())
        .await?
        .ok_or(StoreError::NotFound("template version"))?
        .try_into()
    }

    /// Every version, newest first, without documents.
    pub async fn list_versions(
        &self,
        template_id: Uuid,
    ) -> Result<Vec<TemplateVersion>, StoreError> {
        sqlx::query_as::<_, VersionRow>(&format!(
            "SELECT {VERSION_LIST_COLUMNS} FROM template_versions WHERE template_id = $1 \
             ORDER BY version DESC"
        ))
        .bind(template_id.to_string())
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(TryInto::try_into)
        .collect()
    }

    /// Draft → published. A published version never changes again.
    pub async fn publish_version(
        &self,
        template_id: Uuid,
        version: i32,
    ) -> Result<TemplateVersion, StoreError> {
        let row = sqlx::query_as::<_, VersionRow>(&format!(
            "UPDATE template_versions SET status = 'published', published_at = $3 \
             WHERE template_id = $1 AND version = $2 AND status = 'draft' \
             RETURNING {VERSION_COLUMNS}"
        ))
        .bind(template_id.to_string())
        .bind(version)
        .bind(now())
        .fetch_optional(self.pool())
        .await?;
        match row {
            Some(r) => r.try_into(),
            None => {
                self.get_version(template_id, version).await?;
                Err(StoreError::Conflict(format!(
                    "version {version} is already published"
                )))
            }
        }
    }

    /// Deletes a draft; published versions stay.
    pub async fn delete_draft(&self, template_id: Uuid, version: i32) -> Result<(), StoreError> {
        let done = sqlx::query(
            "DELETE FROM template_versions WHERE template_id = $1 AND version = $2 AND status = 'draft'",
        )
        .bind(template_id.to_string())
        .bind(version)
        .execute(self.pool())
        .await?
        .rows_affected();
        if done == 0 {
            self.get_version(template_id, version).await?;
            return Err(StoreError::Conflict(format!(
                "version {version} is published and can't be deleted"
            )));
        }
        Ok(())
    }

    /// The newest published version, document included.
    pub async fn latest_published(
        &self,
        template_id: Uuid,
    ) -> Result<Option<TemplateVersion>, StoreError> {
        sqlx::query_as::<_, VersionRow>(&format!(
            "SELECT {VERSION_COLUMNS} FROM template_versions \
             WHERE template_id = $1 AND status = 'published' ORDER BY version DESC LIMIT 1"
        ))
        .bind(template_id.to_string())
        .fetch_optional(self.pool())
        .await?
        .map(TryInto::try_into)
        .transpose()
    }

    /// Instances an auto rollout to `version` should update: following
    /// `auto` (their own setting, or the template's), on an older version,
    /// of an active tenant. Oldest first.
    pub async fn instances_behind(
        &self,
        template_id: Uuid,
        version: i32,
    ) -> Result<Vec<(TenantId, Instance)>, StoreError> {
        let cols = INSTANCE_COLUMNS
            .split(", ")
            .map(|c| format!("i.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", ");
        sqlx::query_as::<_, InstanceRow>(&format!(
            "SELECT {cols} FROM template_instances i \
             JOIN templates tp ON tp.id = i.template_id \
             JOIN tenants t ON t.id = i.tenant_id \
             WHERE i.template_id = $1 AND i.version < $2 \
               AND COALESCE(i.rollout, tp.rollout) = 'auto' AND t.status = 'active' \
             ORDER BY i.created_at, i.id"
        ))
        .bind(template_id.to_string())
        .bind(version)
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(|r| {
            let i: Instance = r.try_into()?;
            Ok((i.tenant_id, i))
        })
        .collect()
    }

    pub async fn staged_instances_behind(
        &self,
        template_id: Uuid,
        version: i32,
    ) -> Result<Vec<(TenantId, String, Instance)>, StoreError> {
        let cols = INSTANCE_COLUMNS
            .split(", ")
            .map(|c| format!("i.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", ");
        sqlx::query_as::<_, StagedRow>(&format!(
            "SELECT {cols}, t.slug AS tenant_slug FROM template_instances i \
             JOIN templates tp ON tp.id = i.template_id \
             JOIN tenants t ON t.id = i.tenant_id \
             WHERE i.template_id = $1 AND i.version < $2 \
               AND COALESCE(i.rollout, tp.rollout) = 'staged' AND t.status = 'active' \
             ORDER BY i.created_at, i.id"
        ))
        .bind(template_id.to_string())
        .bind(version)
        .fetch_all(self.pool())
        .await?
        .into_iter()
        .map(|r| {
            let i: Instance = r.row.try_into()?;
            Ok((i.tenant_id, r.tenant_slug, i))
        })
        .collect()
    }

    /// Instances whose last update was a failed move to `version`.
    pub async fn instances_failed_at(
        &self,
        template_id: Uuid,
        version: i32,
    ) -> Result<std::collections::HashSet<Uuid>, StoreError> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT i.id FROM template_instances i \
             JOIN LATERAL (SELECT ok, to_version FROM instance_updates \
               WHERE instance_id = i.id ORDER BY at DESC, id LIMIT 1) u ON true \
             WHERE i.template_id = $1 AND NOT u.ok AND u.to_version = $2",
        )
        .bind(template_id.to_string())
        .bind(version)
        .fetch_all(self.pool())
        .await?;
        ids.iter().map(|id| parse_id(id)).collect()
    }

    /// Marks `version` of a staged template as promoted to everyone.
    pub async fn promote_template(
        &self,
        template_id: Uuid,
        version: i32,
    ) -> Result<Template, StoreError> {
        sqlx::query_as::<_, TemplateRow>(&format!(
            "UPDATE templates SET promoted_version = $2, updated_at = $3 WHERE id = $1 \
             RETURNING {TEMPLATE_COLUMNS}"
        ))
        .bind(template_id.to_string())
        .bind(version)
        .bind(now())
        .fetch_optional(self.pool())
        .await?
        .ok_or(StoreError::NotFound("template"))?
        .try_into()
    }
}

impl OperatorStore {
    /// How many instances (of any tenant) are on each version.
    pub async fn instance_counts(
        &self,
        template_id: Uuid,
    ) -> Result<BTreeMap<i32, i64>, StoreError> {
        let rows: Vec<(i32, i64)> = sqlx::query_as(
            "SELECT version, count(*) FROM template_instances WHERE template_id = $1 GROUP BY version",
        )
        .bind(template_id.to_string())
        .fetch_all(self.pool())
        .await?;
        Ok(rows.into_iter().collect())
    }
}

impl TenantStore {
    pub(crate) async fn pg_tx(&self) -> Result<Transaction<'static, Postgres>, StoreError> {
        let Db::Pg { app, .. } = &self.store.db else {
            return Err(StoreError::Unsupported("templates"));
        };
        let mut tx = app.begin().await?;
        crate::pg::set_tenant(&mut tx, self.tenant).await?;
        Ok(tx)
    }

    /// Marks `project_id` as made from `template_id` at `version`.
    pub async fn create_instance(
        &self,
        project_id: Uuid,
        template_id: Uuid,
        version: i32,
        variables: &BTreeMap<String, String>,
        rollout: Option<Rollout>,
        keep_removed: bool,
    ) -> Result<Instance, StoreError> {
        self.ensure_project(project_id).await?;
        let mut tx = self.pg_tx().await?;
        let ts = now();
        let row = sqlx::query_as::<_, InstanceRow>(&format!(
            "INSERT INTO template_instances (id, project_id, template_id, version, variables, rollout, \
             keep_removed, created_at, updated_at, managed_source_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, (SELECT managed_source_id FROM templates WHERE id = $3)) \
             RETURNING {INSTANCE_COLUMNS}"
        ))
        .bind(Uuid::new_v4().to_string())
        .bind(project_id.to_string())
        .bind(template_id.to_string())
        .bind(version)
        .bind(to_json(variables))
        .bind(rollout.map(Rollout::as_str))
        .bind(keep_removed)
        .bind(ts)
        .bind(ts)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| on_unique(e, || "this project is already a template instance".into()))?;
        tx.commit().await?;
        row.try_into()
    }

    pub async fn instance_for_project(
        &self,
        project_id: Uuid,
    ) -> Result<Option<Instance>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row = sqlx::query_as::<_, InstanceRow>(&format!(
            "SELECT {INSTANCE_COLUMNS} FROM template_instances WHERE project_id = $1"
        ))
        .bind(project_id.to_string())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(TryInto::try_into).transpose()
    }

    /// Changes an instance's settings; `None` keeps a value, and
    /// `rollout: Some(None)` goes back to the template's setting.
    pub async fn update_instance_settings(
        &self,
        project_id: Uuid,
        variables: Option<&BTreeMap<String, String>>,
        rollout: Option<Option<Rollout>>,
        keep_removed: Option<bool>,
    ) -> Result<Instance, StoreError> {
        let mut tx = self.pg_tx().await?;
        let row = sqlx::query_as::<_, InstanceRow>(&format!(
            "UPDATE template_instances SET \
               variables = COALESCE($2, variables), \
               rollout = CASE WHEN $3 THEN $4 ELSE rollout END, \
               keep_removed = COALESCE($5, keep_removed), \
               updated_at = $6 \
             WHERE project_id = $1 RETURNING {INSTANCE_COLUMNS}"
        ))
        .bind(project_id.to_string())
        .bind(variables.map(to_json))
        .bind(rollout.is_some())
        .bind(rollout.flatten().map(Rollout::as_str))
        .bind(keep_removed)
        .bind(now())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("template instance"))?;
        tx.commit().await?;
        row.try_into()
    }

    /// Records one update attempt (successful or not).
    pub async fn record_update(
        &self,
        instance_id: Uuid,
        from: Option<i32>,
        to: i32,
        ok: bool,
        report: &serde_json::Value,
        by: &str,
    ) -> Result<InstanceUpdate, StoreError> {
        let mut tx = self.pg_tx().await?;
        let u = InstanceUpdate {
            id: Uuid::new_v4(),
            instance_id,
            from_version: from,
            to_version: to,
            ok,
            report: report.clone(),
            by: by.to_owned(),
            at: now(),
        };
        sqlx::query(
            "INSERT INTO instance_updates (id, instance_id, from_version, to_version, ok, report, by_name, at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(u.id.to_string())
        .bind(instance_id.to_string())
        .bind(from)
        .bind(to)
        .bind(ok)
        .bind(report.to_string())
        .bind(by)
        .bind(u.at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(u)
    }

    /// A project's update history, newest first.
    pub async fn list_updates(
        &self,
        project_id: Uuid,
        limit: i64,
    ) -> Result<Vec<InstanceUpdate>, StoreError> {
        let mut tx = self.pg_tx().await?;
        let rows = sqlx::query_as::<_, UpdateRow>(
            "SELECT u.id, u.instance_id, u.from_version, u.to_version, u.ok, u.report, u.by_name, u.at \
             FROM instance_updates u JOIN template_instances i ON i.id = u.instance_id \
             WHERE i.project_id = $1 ORDER BY u.at DESC, u.id LIMIT $2",
        )
        .bind(project_id.to_string())
        .bind(limit.clamp(1, 500))
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.into_iter().map(TryInto::try_into).collect()
    }
}
