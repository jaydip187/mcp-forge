use crate::tenant::TenantStore;
use chrono::{DateTime, Utc};
use forge_core::{changed_fields, Overrides, Source, ToolDef, ToolInput, ValidationErrors};
use uuid::Uuid;

use crate::{from_json, now, parse_id, StoreError};

#[derive(sqlx::FromRow)]
pub(crate) struct ToolRow {
    id: String,
    project_id: String,
    name: String,
    description: String,
    kind: String,
    enabled: bool,
    tags: String,
    source: String,
    overrides: String,
    response_shape: Option<String>,
    require_approval: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TryFrom<ToolRow> for ToolDef {
    type Error = StoreError;
    fn try_from(r: ToolRow) -> Result<Self, StoreError> {
        Ok(ToolDef {
            id: parse_id(&r.id)?,
            project_id: parse_id(&r.project_id)?,
            name: r.name,
            description: r.description,
            kind: from_json(&r.kind, "tool kind")?,
            enabled: r.enabled,
            tags: from_json(&r.tags, "tool tags")?,
            source: from_json(&r.source, "tool source")?,
            overrides: from_json(&r.overrides, "tool overrides")?,
            response_shape: r.response_shape,
            require_approval: r.require_approval,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

pub(crate) const COLUMNS: &str =
    "id, project_id, name, description, kind, enabled, tags, source, overrides, \
                       response_shape, require_approval, created_at, updated_at";

pub(crate) fn name_taken(name: &str) -> impl FnOnce() -> String + '_ {
    move || format!("a tool named `{name}` already exists in this project")
}

pub(crate) fn new_tool_def(project_id: Uuid, input: &ToolInput, source: Source) -> ToolDef {
    let ts = now();
    ToolDef {
        id: Uuid::new_v4(),
        project_id,
        name: input.name.clone(),
        description: input.description.clone(),
        kind: input.kind.clone(),
        enabled: input.enabled,
        tags: input.tags.clone(),
        source,
        overrides: Overrides::default(),
        response_shape: input.response_shape.clone(),
        require_approval: input.require_approval,
        created_at: ts,
        updated_at: ts,
    }
}

pub(crate) fn apply_input(tool: &mut ToolDef, input: &ToolInput) {
    tool.name = input.name.clone();
    tool.description = input.description.clone();
    tool.kind = input.kind.clone();
    tool.enabled = input.enabled;
    tool.tags = input.tags.clone();
    tool.response_shape = input.response_shape.clone();
    tool.require_approval = input.require_approval;
    tool.updated_at = now();
}

impl TenantStore {
    /// Creates a manual tool. Importers will set other sources (Stage 4+).
    pub async fn create_tool(
        &self,
        project_id: Uuid,
        input: &ToolInput,
    ) -> Result<ToolDef, StoreError> {
        input.validate()?;
        self.ensure_project(project_id).await?;
        self.check_auth_ref(project_id, input).await?;
        let tool = new_tool_def(project_id, input, Source::Manual);
        with_db!(self, |conn| insert_tool!(&mut *conn, &tool));
        Ok(tool)
    }

    pub async fn list_tools(&self, project_id: Uuid) -> Result<Vec<ToolDef>, StoreError> {
        self.ensure_project(project_id).await?;
        with_db!(self, |conn| sqlx::query_as::<_, ToolRow>(&format!(
            "SELECT {COLUMNS} FROM tools WHERE project_id = $1 ORDER BY name"
        ))
        .bind(project_id.to_string())
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(ToolDef::try_from)
        .collect())
    }

    pub async fn get_tool(&self, project_id: Uuid, id: Uuid) -> Result<ToolDef, StoreError> {
        with_db!(self, |conn| sqlx::query_as::<_, ToolRow>(&format!(
            "SELECT {COLUMNS} FROM tools WHERE project_id = $1 AND id = $2"
        ))
        .bind(project_id.to_string())
        .bind(id.to_string())
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::NotFound("tool"))?
        .try_into())
    }

    pub async fn get_tool_by_name(
        &self,
        project_id: Uuid,
        name: &str,
    ) -> Result<ToolDef, StoreError> {
        with_db!(self, |conn| sqlx::query_as::<_, ToolRow>(&format!(
            "SELECT {COLUMNS} FROM tools WHERE project_id = $1 AND name = $2"
        ))
        .bind(project_id.to_string())
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::NotFound("tool"))?
        .try_into())
    }

    /// Replaces the user-editable fields; `source` and `created_at` are kept.
    /// On an imported tool, every field that changes is recorded in
    /// `overrides` so a later re-import keeps the user's version.
    pub async fn update_tool(
        &self,
        project_id: Uuid,
        id: Uuid,
        input: &ToolInput,
    ) -> Result<ToolDef, StoreError> {
        input.validate()?;
        let mut tool = self.get_tool(project_id, id).await?;
        self.check_auth_ref(project_id, input).await?;
        if tool.source != Source::Manual && tool.kind.type_name() != input.kind.type_name() {
            return Err(ValidationErrors::single(
                "kind.type",
                "an imported tool can't change its kind",
            )
            .into());
        }
        if tool.source != Source::Manual {
            for f in changed_fields(&tool.input(), input) {
                tool.overrides.fields.insert(f.to_owned());
            }
        }
        apply_input(&mut tool, input);
        with_db!(self, |conn| write_tool!(&mut *conn, &tool));
        Ok(tool)
    }

    /// Stops keeping the user's version of `fields` (all fields if `None`), so
    /// the next re-import takes the spec's values. The current values stay.
    pub async fn reset_overrides(
        &self,
        project_id: Uuid,
        id: Uuid,
        fields: Option<&[String]>,
    ) -> Result<ToolDef, StoreError> {
        let mut tool = self.get_tool(project_id, id).await?;
        match fields {
            None => tool.overrides.fields.clear(),
            Some(fs) => {
                for f in fs {
                    tool.overrides.fields.remove(f);
                }
            }
        }
        tool.updated_at = now();
        with_db!(self, |conn| write_tool!(&mut *conn, &tool));
        Ok(tool)
    }

    pub async fn delete_tool(&self, project_id: Uuid, id: Uuid) -> Result<(), StoreError> {
        let done = with_db!(self, |conn| sqlx::query(
            "DELETE FROM tools WHERE project_id = $1 AND id = $2"
        )
        .bind(project_id.to_string())
        .bind(id.to_string())
        .execute(&mut *conn)
        .await?
        .rows_affected());
        if done == 0 {
            return Err(StoreError::NotFound("tool"));
        }
        Ok(())
    }

    /// A tool may only reference an auth config or DB connection from its
    /// own project.
    pub async fn check_auth_ref(
        &self,
        project_id: Uuid,
        input: &ToolInput,
    ) -> Result<(), StoreError> {
        if let Some(conn_id) = input.kind.connection_ref() {
            match self.get_connection(project_id, conn_id).await {
                Ok(_) => {}
                Err(StoreError::NotFound(_)) => {
                    return Err(ValidationErrors::single(
                        "kind.connection_id",
                        format!("no connection {conn_id} in this project"),
                    )
                    .into())
                }
                Err(e) => return Err(e),
            }
        }
        let Some(auth_id) = input.kind.auth_ref() else {
            return Ok(());
        };
        match self.get_auth_config(project_id, auth_id).await {
            Ok(_) => Ok(()),
            Err(StoreError::NotFound(_)) => Err(ValidationErrors::single(
                "kind.auth_ref",
                format!("no auth config {auth_id} in this project"),
            )
            .into()),
            Err(e) => Err(e),
        }
    }
}
