//! Bulk import of auth configs, DB connections and tools (the YAML bundle),
//! all or nothing.

use crate::tenant::TenantStore;
use std::collections::HashMap;

use forge_core::{
    AuthConfigInput, DbConnectionInput, PromptInput, ResourceInput, ToolInput, ValidationErrors,
};
use serde::Serialize;
use uuid::Uuid;

use crate::connections::new_connection;
use crate::tools::{apply_input, new_tool_def};
use crate::{now, to_json, StoreError};

#[cfg(feature = "pg")]
use crate::secret_owners::{OwnerChange, SaveOwners};
/// What an import does in its transaction before writing the bundle.
#[cfg(feature = "pg")]
enum First {
    Owners(OwnerChange),
    TenantChange,
}
/// Only hosted mode has secret owners.
#[cfg(not(feature = "pg"))]
type First = std::convert::Infallible;

/// What to do when an item with the same name already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    /// Abort the whole import.
    #[default]
    Fail,
    /// Keep the existing item.
    Skip,
    /// Overwrite the existing item.
    Replace,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BundleReport {
    pub auth_created: Vec<String>,
    pub auth_updated: Vec<String>,
    /// Existing configs kept (identical, or skipped by policy).
    pub auth_kept: Vec<String>,
    pub connections_created: Vec<String>,
    pub connections_updated: Vec<String>,
    /// Existing connections kept (identical, or skipped by policy).
    pub connections_kept: Vec<String>,
    pub tools_created: Vec<String>,
    pub tools_updated: Vec<String>,
    pub tools_skipped: Vec<String>,
    pub resources_created: Vec<String>,
    pub resources_updated: Vec<String>,
    /// Existing resources kept (identical, or skipped by policy).
    pub resources_kept: Vec<String>,
    pub prompts_created: Vec<String>,
    pub prompts_updated: Vec<String>,
    /// Existing prompts kept (identical, or skipped by policy).
    pub prompts_kept: Vec<String>,
}

/// Everything a bundle imports, by reference.
#[derive(Debug, Clone, Copy)]
pub struct BundleParts<'a> {
    pub auths: &'a [AuthConfigInput],
    pub conns: &'a [DbConnectionInput],
    pub tools: &'a [BundleTool],
    pub resources: &'a [ResourceInput],
    pub prompts: &'a [PromptInput],
}

/// A bundle tool with its references by name.
#[derive(Debug, Clone, PartialEq)]
pub struct BundleTool {
    pub input: ToolInput,
    /// Auth config name (HTTP tools).
    pub auth: Option<String>,
    /// DB connection name (SQL tools).
    pub connection: Option<String>,
    /// Stable identity across template versions (version 2 bundles);
    /// `None` means the tool name.
    pub key: Option<String>,
    /// Fields an instance may change (templates only).
    pub overridable: Option<Vec<String>>,
}

impl TenantStore {
    /// Imports auth configs, connections, then tools. A tool's `auth` /
    /// `connection` names an item from the bundle or already in the project.
    /// New tools are manual tools.
    pub async fn import_bundle(
        &self,
        project_id: Uuid,
        auths: &[AuthConfigInput],
        conns: &[DbConnectionInput],
        tools: &[BundleTool],
        policy: ConflictPolicy,
    ) -> Result<BundleReport, StoreError> {
        self.import_bundle_checked(project_id, auths, conns, tools, policy, false)
            .await
    }

    /// [`import_bundle`](Self::import_bundle), or with `dry_run` the same
    /// work and report rolled back.
    pub async fn import_bundle_checked(
        &self,
        project_id: Uuid,
        auths: &[AuthConfigInput],
        conns: &[DbConnectionInput],
        tools: &[BundleTool],
        policy: ConflictPolicy,
        dry_run: bool,
    ) -> Result<BundleReport, StoreError> {
        let parts = BundleParts {
            auths,
            conns,
            tools,
            resources: &[],
            prompts: &[],
        };
        self.import_bundle_parts(project_id, &parts, policy, dry_run)
            .await
    }

    /// Imports every part of a bundle in one transaction; with `dry_run`
    /// the work and report are rolled back.
    pub async fn import_bundle_parts(
        &self,
        project_id: Uuid,
        parts: &BundleParts<'_>,
        policy: ConflictPolicy,
        dry_run: bool,
    ) -> Result<BundleReport, StoreError> {
        self.import_parts(project_id, parts, policy, dry_run, None)
            .await
    }

    /// Imports every part of a bundle and changes the project's secret
    /// owners, both or neither. The change comes first, so the names in use
    /// are those from before the import. Hosted mode only.
    #[cfg(feature = "pg")]
    pub async fn import_bundle_with_owners(
        &self,
        project_id: Uuid,
        parts: &BundleParts<'_>,
        policy: ConflictPolicy,
        change: OwnerChange,
    ) -> Result<BundleReport, StoreError> {
        let first = First::Owners(change);
        self.import_parts(project_id, parts, policy, false, Some(first))
            .await
    }

    /// Imports every part of a bundle as the tenant's own content: refused if
    /// the project has the operator's secrets, and it never gets one after.
    /// Hosted mode only.
    #[cfg(feature = "pg")]
    pub async fn import_bundle_as_tenant(
        &self,
        project_id: Uuid,
        parts: &BundleParts<'_>,
        policy: ConflictPolicy,
    ) -> Result<BundleReport, StoreError> {
        let first = Some(First::TenantChange);
        self.import_parts(project_id, parts, policy, false, first)
            .await
    }

    async fn import_parts(
        &self,
        project_id: Uuid,
        parts: &BundleParts<'_>,
        policy: ConflictPolicy,
        dry_run: bool,
        first: Option<First>,
    ) -> Result<BundleReport, StoreError> {
        #[cfg(not(feature = "pg"))]
        let _ = first;
        let BundleParts {
            auths,
            conns,
            tools,
            resources,
            prompts,
        } = *parts;
        self.ensure_project(project_id).await?;
        let mut errs = ValidationErrors::default();
        for (i, a) in auths.iter().enumerate() {
            if let Err(e) = a.validate() {
                for f in e.errors {
                    errs.push(format!("auth_configs[{i}].{}", f.field), f.message);
                }
            }
        }
        let existing_auth: HashMap<String, _> = self
            .list_auth_configs(project_id)
            .await?
            .into_iter()
            .map(|a| (a.name.clone(), a))
            .collect();
        for (i, c) in conns.iter().enumerate() {
            if let Err(e) = c.validate() {
                for f in e.errors {
                    errs.push(format!("db_connections[{i}].{}", f.field), f.message);
                }
            }
        }
        let existing_conns: HashMap<String, _> = self
            .list_connections(project_id)
            .await?
            .into_iter()
            .map(|c| (c.name.clone(), c))
            .collect();
        let existing_tools: HashMap<String, _> = self
            .list_tools(project_id)
            .await?
            .into_iter()
            .map(|t| (t.name.clone(), t))
            .collect();

        for (i, r) in resources.iter().enumerate() {
            if let Err(e) = r.validate() {
                for f in e.errors {
                    errs.push(format!("resources[{i}].{}", f.field), f.message);
                }
            }
        }
        for (i, p) in prompts.iter().enumerate() {
            if let Err(e) = p.validate() {
                for f in e.errors {
                    errs.push(format!("prompts[{i}].{}", f.field), f.message);
                }
            }
        }
        let existing_resources: HashMap<String, _> = self
            .list_resources(project_id)
            .await?
            .into_iter()
            .map(|r| (r.name.clone(), r))
            .collect();
        let existing_prompts: HashMap<String, _> = self
            .list_prompts(project_id)
            .await?
            .into_iter()
            .map(|p| (p.name.clone(), p))
            .collect();

        let mut report = BundleReport::default();
        let mut auth_ids: HashMap<String, Uuid> = existing_auth
            .iter()
            .map(|(n, a)| (n.clone(), a.id))
            .collect();
        with_db!(self, |tx| {
            #[cfg(feature = "pg")]
            match first {
                Some(First::Owners(change)) => tx.save_owners(project_id, change).await?,
                Some(First::TenantChange) => tx.take_tenant_change(project_id).await?,
                None => {}
            }
            for a in auths {
                match existing_auth.get(&a.name) {
                    Some(cur) if cur.kind == a.kind && cur.secret_ref == a.secret_ref => {
                        report.auth_kept.push(a.name.clone());
                    }
                    Some(_) if policy == ConflictPolicy::Fail => {
                        return Err(StoreError::Conflict(format!(
                            "an auth config named `{}` already exists with different settings",
                            a.name
                        )));
                    }
                    Some(_) if policy == ConflictPolicy::Skip => {
                        report.auth_kept.push(a.name.clone())
                    }
                    Some(cur) => {
                        sqlx::query(
                        "UPDATE auth_configs SET kind = $1, secret_ref = $2, updated_at = $3 WHERE id = $4",
                    )
                    .bind(to_json(&a.kind))
                    .bind(a.secret_ref.as_str())
                    .bind(now())
                    .bind(cur.id.to_string())
                    .execute(&mut *tx)
                    .await?;
                        if cur.kind != a.kind {
                            // Tokens belong to the old endpoints/client.
                            sqlx::query("DELETE FROM oauth_tokens WHERE auth_config_id = $1")
                                .bind(cur.id.to_string())
                                .execute(&mut *tx)
                                .await?;
                        }
                        report.auth_updated.push(a.name.clone());
                    }
                    None => {
                        let id = Uuid::new_v4();
                        let ts = now();
                        sqlx::query(
                        "INSERT INTO auth_configs (id, project_id, name, kind, secret_ref, created_at, updated_at) \
                         VALUES ($1, $2, $3, $4, $5, $6, $7)",
                    )
                    .bind(id.to_string())
                    .bind(project_id.to_string())
                    .bind(&a.name)
                    .bind(to_json(&a.kind))
                    .bind(a.secret_ref.as_str())
                    .bind(ts)
                    .bind(ts)
                    .execute(&mut *tx)
                    .await?;
                        auth_ids.insert(a.name.clone(), id);
                        report.auth_created.push(a.name.clone());
                    }
                }
            }

            let mut conn_ids: HashMap<String, Uuid> = existing_conns
                .iter()
                .map(|(n, c)| (n.clone(), c.id))
                .collect();
            for c in conns {
                match existing_conns.get(&c.name) {
                    Some(cur) if &cur.input() == c => report.connections_kept.push(c.name.clone()),
                    Some(_) if policy == ConflictPolicy::Fail => {
                        return Err(StoreError::Conflict(format!(
                            "a connection named `{}` already exists with different settings",
                            c.name
                        )));
                    }
                    Some(_) if policy == ConflictPolicy::Skip => {
                        report.connections_kept.push(c.name.clone())
                    }
                    Some(cur) => {
                        if cur.driver != c.driver {
                            return Err(StoreError::Conflict(format!(
                                "connection `{}` exists with a different driver",
                                c.name
                            )));
                        }
                        let mut updated = new_connection(project_id, c);
                        updated.id = cur.id;
                        updated.created_at = cur.created_at;
                        sqlx::query("DELETE FROM db_connections WHERE id = $1")
                            .bind(cur.id.to_string())
                            .execute(&mut *tx)
                            .await?;
                        insert_connection!(&mut *tx, &updated);
                        report.connections_updated.push(c.name.clone());
                    }
                    None => {
                        let created = new_connection(project_id, c);
                        insert_connection!(&mut *tx, &created);
                        conn_ids.insert(c.name.clone(), created.id);
                        report.connections_created.push(c.name.clone());
                    }
                }
            }

            let mut resolved = Vec::with_capacity(tools.len());
            for (i, bt) in tools.iter().enumerate() {
                let mut t = bt.input.clone();
                let auth_ref = match &bt.auth {
                    None => None,
                    Some(name) => match auth_ids.get(name) {
                        Some(id) => Some(*id),
                        None => {
                            errs.push(
                                format!("tools[{i}].auth"),
                                format!("no auth config named `{name}`"),
                            );
                            None
                        }
                    },
                };
                t.kind.set_auth_ref(auth_ref);
                if t.kind.connection_ref().is_some() {
                    match bt.connection.as_ref().and_then(|n| conn_ids.get(n)) {
                        Some(id) => t.kind.set_connection_ref(*id),
                        None => errs.push(
                            format!("tools[{i}].connection"),
                            match &bt.connection {
                                Some(n) => format!("no connection named `{n}`"),
                                None => {
                                    "database tools need `connection: <connection name>`".into()
                                }
                            },
                        ),
                    }
                }
                if let Err(e) = t.validate() {
                    for f in e.errors {
                        errs.push(format!("tools[{i}].{}", f.field), f.message);
                    }
                }
                resolved.push(t);
            }
            if !errs.is_empty() {
                return Err(errs.into());
            }

            for t in resolved {
                match existing_tools.get(&t.name) {
                    Some(_) if policy == ConflictPolicy::Fail => {
                        return Err(StoreError::Conflict(format!(
                            "a tool named `{}` already exists in this project",
                            t.name
                        )));
                    }
                    Some(_) if policy == ConflictPolicy::Skip => {
                        report.tools_skipped.push(t.name.clone())
                    }
                    Some(cur) => {
                        let mut cur = cur.clone();
                        apply_input(&mut cur, &t);
                        write_tool!(&mut *tx, &cur);
                        report.tools_updated.push(t.name.clone());
                    }
                    None => {
                        let tool = new_tool_def(project_id, &t, forge_core::Source::Manual);
                        insert_tool!(&mut *tx, &tool);
                        report.tools_created.push(t.name.clone());
                    }
                }
            }
            let ts = now();
            for r in resources {
                match existing_resources.get(&r.name) {
                    Some(cur)
                        if cur.description == r.description
                            && cur.mime_type == r.mime_type
                            && cur.content == r.content =>
                    {
                        report.resources_kept.push(r.name.clone())
                    }
                    Some(_) if policy == ConflictPolicy::Fail => {
                        return Err(StoreError::Conflict(format!(
                            "a resource named `{}` already exists with different content",
                            r.name
                        )));
                    }
                    Some(_) if policy == ConflictPolicy::Skip => {
                        report.resources_kept.push(r.name.clone())
                    }
                    Some(cur) => {
                        sqlx::query(
                            "UPDATE resources SET description = $1, mime_type = $2, content = $3, updated_at = $4 \
                             WHERE project_id = $5 AND id = $6",
                        )
                        .bind(&r.description)
                        .bind(&r.mime_type)
                        .bind(&r.content)
                        .bind(ts)
                        .bind(project_id.to_string())
                        .bind(cur.id.to_string())
                        .execute(&mut *tx)
                        .await?;
                        report.resources_updated.push(r.name.clone());
                    }
                    None => {
                        sqlx::query(
                            "INSERT INTO resources (id, project_id, name, description, mime_type, content, created_at, updated_at) \
                             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                        )
                        .bind(Uuid::new_v4().to_string())
                        .bind(project_id.to_string())
                        .bind(&r.name)
                        .bind(&r.description)
                        .bind(&r.mime_type)
                        .bind(&r.content)
                        .bind(ts)
                        .bind(ts)
                        .execute(&mut *tx)
                        .await?;
                        report.resources_created.push(r.name.clone());
                    }
                }
            }
            for p in prompts {
                let args = to_json(&p.arguments);
                match existing_prompts.get(&p.name) {
                    Some(cur)
                        if cur.description == p.description
                            && cur.arguments == p.arguments
                            && cur.template == p.template =>
                    {
                        report.prompts_kept.push(p.name.clone())
                    }
                    Some(_) if policy == ConflictPolicy::Fail => {
                        return Err(StoreError::Conflict(format!(
                            "a prompt named `{}` already exists with different content",
                            p.name
                        )));
                    }
                    Some(_) if policy == ConflictPolicy::Skip => {
                        report.prompts_kept.push(p.name.clone())
                    }
                    Some(cur) => {
                        sqlx::query(
                            "UPDATE prompts SET description = $1, arguments = $2, template = $3, updated_at = $4 \
                             WHERE project_id = $5 AND id = $6",
                        )
                        .bind(&p.description)
                        .bind(&args)
                        .bind(&p.template)
                        .bind(ts)
                        .bind(project_id.to_string())
                        .bind(cur.id.to_string())
                        .execute(&mut *tx)
                        .await?;
                        report.prompts_updated.push(p.name.clone());
                    }
                    None => {
                        sqlx::query(
                            "INSERT INTO prompts (id, project_id, name, description, arguments, template, created_at, updated_at) \
                             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                        )
                        .bind(Uuid::new_v4().to_string())
                        .bind(project_id.to_string())
                        .bind(&p.name)
                        .bind(&p.description)
                        .bind(&args)
                        .bind(&p.template)
                        .bind(ts)
                        .bind(ts)
                        .execute(&mut *tx)
                        .await?;
                        report.prompts_created.push(p.name.clone());
                    }
                }
            }
            if dry_run {
                // Leaves without committing: the transaction rolls back.
                return Ok(report);
            }
            Ok(report)
        })
    }
}
