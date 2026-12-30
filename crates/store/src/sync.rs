//! Moving a template instance to a rendered version, in one transaction,
//! keeping the instance's allowed edits (hosted mode).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use forge_core::{
    changed_fields, merge_overrides, AuthConfig, AuthConfigInput, DbConnection, DbConnectionInput,
    Overrides, PromptDef, PromptInput, ResourceDef, ResourceInput, Source, ToolDef, ToolInput,
    ToolKind, ValidationErrors,
};
use serde::Serialize;
use uuid::Uuid;

use crate::connections::{new_connection, ConnSettings};
use crate::tools::{apply_input, new_tool_def};
use crate::{now, to_json, StoreError, TenantStore};

/// One tool of a rendered version.
#[derive(Debug, Clone)]
pub struct SyncTool {
    /// Identity across versions.
    pub key: String,
    pub input: ToolInput,
    /// Auth config name.
    pub auth: Option<String>,
    /// DB connection name.
    pub connection: Option<String>,
    /// Fields the instance may change.
    pub overridable: BTreeSet<String>,
    /// A secret it needs isn't set: the tool is kept disabled.
    pub needs_setup: bool,
    /// The sealed secret it uses, if any. Linked projects check it again
    /// inside the sync, so a secret removed meanwhile can't enable a tool.
    pub secret: Option<String>,
}

/// A rendered template version to apply to an instance.
#[derive(Debug, Clone, Copy)]
pub struct TemplateSync<'a> {
    pub template_id: Uuid,
    /// The version the instance moves to.
    pub version: i32,
    /// The instance's variables after the move.
    pub variables: &'a BTreeMap<String, String>,
    pub auths: &'a [AuthConfigInput],
    pub conns: &'a [DbConnectionInput],
    pub tools: &'a [SyncTool],
    pub resources: &'a [ResourceInput],
    pub prompts: &'a [PromptInput],
    /// Disable tools the version no longer has instead of deleting them.
    pub keep_removed: bool,
    /// Report without writing.
    pub dry_run: bool,
    /// The instance's version and variables this sync was decided from:
    /// when the locked row no longer matches, the sync is refused with
    /// [`STALE_INSTANCE`] (another update got there first).
    pub expect: Option<(i32, &'a BTreeMap<String, String>)>,
}

/// The conflict message when the instance changed under a sync.
pub const STALE_INSTANCE: &str = "the instance changed while it was being updated; try again";

/// Names per outcome.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SyncCounts {
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub kept: Vec<String>,
    pub removed: Vec<String>,
}

/// What a sync did (or, dry, would do).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SyncReport {
    pub tools_created: Vec<String>,
    pub tools_updated: Vec<String>,
    pub tools_removed: Vec<String>,
    pub tools_disabled: Vec<String>,
    /// `(tool, field)`: edits the version no longer allows, replaced by
    /// the template's value.
    pub overrides_dropped: Vec<(String, String)>,
    /// Tools kept disabled until a secret is set.
    pub needs_setup: Vec<String>,
    /// Chain tools that call a tool the project no longer has.
    pub broken_chains: Vec<String>,
    pub auths: SyncCounts,
    pub connections: SyncCounts,
    pub resources: SyncCounts,
    pub prompts: SyncCounts,
}

fn collect<T>(errs: &mut ValidationErrors, at: String, r: Result<T, ValidationErrors>) {
    if let Err(e) = r {
        for f in e.errors {
            errs.push(format!("{at}.{}", f.field), f.message);
        }
    }
}

impl TenantStore {
    /// Applies a rendered version to the project's instance. Locks the
    /// instance row first, so concurrent syncs of one instance run one
    /// after the other and the second sees the first's result.
    pub async fn sync_template(
        &self,
        project_id: Uuid,
        s: &TemplateSync<'_>,
    ) -> Result<SyncReport, StoreError> {
        let mut errs = ValidationErrors::default();
        for (i, a) in s.auths.iter().enumerate() {
            collect(&mut errs, format!("auth_configs[{i}]"), a.validate());
        }
        for (i, c) in s.conns.iter().enumerate() {
            collect(&mut errs, format!("db_connections[{i}]"), c.validate());
        }
        for (i, r) in s.resources.iter().enumerate() {
            collect(&mut errs, format!("resources[{i}]"), r.validate());
        }
        for (i, p) in s.prompts.iter().enumerate() {
            collect(&mut errs, format!("prompts[{i}]"), p.validate());
        }
        let mut keys = BTreeSet::new();
        for (i, t) in s.tools.iter().enumerate() {
            if !keys.insert(t.key.as_str()) {
                errs.push(
                    format!("tools[{i}].key"),
                    format!("key `{}` is used twice", t.key),
                );
            }
        }
        errs.clone().into_result()?;

        let pid = project_id.to_string();
        let mut tx = self.pg_tx().await?;
        let locked: Option<(i32, String, bool)> = sqlx::query_as(
            "SELECT version, variables, managed_source_id IS NOT NULL \
             FROM template_instances WHERE project_id = $1 FOR UPDATE",
        )
        .bind(&pid)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((locked_version, locked_vars, managed)) = locked else {
            return Err(StoreError::NotFound("template instance"));
        };
        if let Some((version, vars)) = s.expect {
            let current: BTreeMap<String, String> =
                crate::from_json(&locked_vars, "instance variables")?;
            if locked_version != version || &current != vars {
                return Err(StoreError::Conflict(STALE_INSTANCE.into()));
            }
        }

        // Linked projects keep the tenant's choice of `enabled` apart while
        // a missing secret holds a tool off.
        let (preferences, secrets) = if managed {
            let needed: Vec<&str> = s.tools.iter().filter_map(|t| t.secret.as_deref()).collect();
            (
                crate::managed_projects::setup_preferences(&mut tx, &pid).await?,
                sqlx::query_scalar(
                    "SELECT n FROM unnest($1::text[]) AS n WHERE project_secret_set($2, $3, n)",
                )
                .bind(needed)
                .bind(self.tenant.0.to_string())
                .bind(&pid)
                .fetch_all(&mut *tx)
                .await?
                .into_iter()
                .collect::<BTreeSet<String>>(),
            )
        } else {
            Default::default()
        };
        let needs_setup = |st: &SyncTool| {
            if managed {
                st.secret.as_ref().is_some_and(|n| !secrets.contains(n))
            } else {
                st.needs_setup
            }
        };

        let mut report = SyncReport::default();
        let ts = now();

        // Rolled back with everything else on a dry run.
        let refs = s.auths.iter().map(|a| a.secret_ref.as_str());
        let refs = refs.chain(s.conns.iter().map(|c| c.dsn_ref.as_str()));
        let after = refs.filter_map(|r| r.strip_prefix("sealed:")).collect();
        crate::secret_owners::keep_dropped_owners(&mut tx, project_id, &after).await?;

        // 1. Auth configs and connections, by name, updated in place.
        let existing_auths: HashMap<String, AuthConfig> =
            sqlx::query_as::<_, crate::auth::AuthRow>(&format!(
                "SELECT {} FROM auth_configs WHERE project_id = $1",
                crate::auth::COLUMNS
            ))
            .bind(&pid)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|r| AuthConfig::try_from(r).map(|a| (a.name.clone(), a)))
            .collect::<Result<_, _>>()?;
        let mut auth_ids = HashMap::new();
        for a in s.auths {
            match existing_auths.get(&a.name) {
                Some(cur) if cur.kind == a.kind && cur.secret_ref == a.secret_ref => {
                    report.auths.kept.push(a.name.clone());
                    auth_ids.insert(a.name.clone(), cur.id);
                }
                Some(cur) => {
                    sqlx::query(
                        "UPDATE auth_configs SET kind = $1, secret_ref = $2, updated_at = $3 WHERE id = $4",
                    )
                    .bind(to_json(&a.kind))
                    .bind(a.secret_ref.as_str())
                    .bind(ts)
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
                    report.auths.updated.push(a.name.clone());
                    auth_ids.insert(a.name.clone(), cur.id);
                }
                None => {
                    let id = Uuid::new_v4();
                    sqlx::query(
                        "INSERT INTO auth_configs (id, project_id, name, kind, secret_ref, created_at, updated_at) \
                         VALUES ($1, $2, $3, $4, $5, $6, $7)",
                    )
                    .bind(id.to_string())
                    .bind(&pid)
                    .bind(&a.name)
                    .bind(to_json(&a.kind))
                    .bind(a.secret_ref.as_str())
                    .bind(ts)
                    .bind(ts)
                    .execute(&mut *tx)
                    .await?;
                    report.auths.created.push(a.name.clone());
                    auth_ids.insert(a.name.clone(), id);
                }
            }
        }

        let existing_conns: HashMap<String, DbConnection> =
            sqlx::query_as::<_, crate::connections::ConnRow>(&format!(
                "SELECT {} FROM db_connections WHERE project_id = $1",
                crate::connections::COLUMNS
            ))
            .bind(&pid)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|r| DbConnection::try_from(r).map(|c| (c.name.clone(), c)))
            .collect::<Result<_, _>>()?;
        let mut conn_ids = HashMap::new();
        for c in s.conns {
            match existing_conns.get(&c.name) {
                Some(cur) if &cur.input() == c => {
                    report.connections.kept.push(c.name.clone());
                    conn_ids.insert(c.name.clone(), cur.id);
                }
                Some(cur) => {
                    let mut updated = new_connection(project_id, c);
                    updated.id = cur.id;
                    sqlx::query(
                        "UPDATE db_connections SET driver = $1, dsn_ref = $2, settings = $3, updated_at = $4 \
                         WHERE id = $5",
                    )
                    .bind(updated.driver.as_str())
                    .bind(updated.dsn_ref.as_str())
                    .bind(to_json(&ConnSettings::from(&updated)))
                    .bind(ts)
                    .bind(cur.id.to_string())
                    .execute(&mut *tx)
                    .await?;
                    report.connections.updated.push(c.name.clone());
                    conn_ids.insert(c.name.clone(), cur.id);
                }
                None => {
                    let created = new_connection(project_id, c);
                    insert_connection!(&mut *tx, &created);
                    report.connections.created.push(c.name.clone());
                    conn_ids.insert(c.name.clone(), created.id);
                }
            }
        }

        // 2. Tools, by template key.
        let mut resolved = Vec::with_capacity(s.tools.len());
        for (i, st) in s.tools.iter().enumerate() {
            let mut t = st.input.clone();
            let auth = match &st.auth {
                None => None,
                Some(n) => match auth_ids.get(n) {
                    Some(id) => Some(*id),
                    None => {
                        errs.push(
                            format!("tools[{i}].auth"),
                            format!("no auth config named `{n}`"),
                        );
                        None
                    }
                },
            };
            t.kind.set_auth_ref(auth);
            if t.kind.connection_ref().is_some() {
                match st.connection.as_ref().and_then(|n| conn_ids.get(n)) {
                    Some(id) => t.kind.set_connection_ref(*id),
                    None => errs.push(
                        format!("tools[{i}].connection"),
                        "database tools need the name of a connection in the template",
                    ),
                }
            }
            collect(&mut errs, format!("tools[{i}]"), t.validate());
            resolved.push((st, t));
        }
        errs.into_result()?;

        let tools: Vec<ToolDef> = sqlx::query_as::<_, crate::tools::ToolRow>(&format!(
            "SELECT {} FROM tools WHERE project_id = $1 ORDER BY name",
            crate::tools::COLUMNS
        ))
        .bind(&pid)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(ToolDef::try_from)
        .collect::<Result<_, _>>()?;
        let mut by_key: HashMap<String, ToolDef> = HashMap::new();
        for t in tools {
            if let Some((tpl, key)) = t.source.template_key() {
                if tpl == s.template_id {
                    by_key.insert(key.to_owned(), t);
                }
            }
        }

        if managed {
            // A linked project never loses a local edit silently.
            let lost: Vec<(String, String)> = s
                .tools
                .iter()
                .filter_map(|st| Some((st, by_key.get(&st.key)?)))
                .flat_map(|(st, cur)| {
                    cur.overrides
                        .fields
                        .difference(&st.overridable)
                        .map(|f| (st.key.clone(), f.clone()))
                })
                .collect();
            if !lost.is_empty() {
                return Err(StoreError::Overrides(lost));
            }
        }

        // Removed keys first, so their names are free for the rest.
        let mut removed: Vec<&ToolDef> = by_key
            .iter()
            .filter(|(k, _)| !keys.contains(k.as_str()))
            .map(|(_, t)| t)
            .collect();
        removed.sort_by(|a, b| a.name.cmp(&b.name));
        for t in removed {
            if s.keep_removed {
                if t.enabled {
                    sqlx::query("UPDATE tools SET enabled = false, updated_at = $1 WHERE id = $2")
                        .bind(ts)
                        .bind(t.id.to_string())
                        .execute(&mut *tx)
                        .await?;
                    report.tools_disabled.push(t.name.clone());
                }
            } else {
                sqlx::query("DELETE FROM tools WHERE id = $1")
                    .bind(t.id.to_string())
                    .execute(&mut *tx)
                    .await?;
                report.tools_removed.push(t.name.clone());
            }
        }

        // Names can move between tools (a swap), and they are unique at every
        // step: free the ones about to change.
        for (st, input) in &resolved {
            if let Some(cur) = by_key.get(&st.key).filter(|c| c.name != input.name) {
                sqlx::query("UPDATE tools SET name = $1 WHERE id = $1")
                    .bind(cur.id.to_string())
                    .execute(&mut *tx)
                    .await?;
            }
        }

        let source = |key: &str| Source::Template {
            template_id: s.template_id,
            key: key.to_owned(),
        };
        let mut fresh = Vec::new();
        for (st, input) in resolved {
            let Some(cur) = by_key.get(&st.key) else {
                fresh.push((st, input));
                continue;
            };
            let mut kept: BTreeSet<String> = cur
                .overrides
                .fields
                .intersection(&st.overridable)
                .cloned()
                .collect();
            let setup = needs_setup(st);
            if setup && !managed {
                // Off until its secret is set; then the template's value
                // applies, not the value this forced.
                kept.remove("enabled");
            }
            let preference = preferences.get(&cur.id).copied();
            let mut local = cur.input();
            local.enabled = preference.unwrap_or(local.enabled);
            let mut merged = merge_overrides(
                &local,
                &Overrides {
                    fields: kept.clone(),
                },
                &input,
            );
            for f in cur.overrides.fields.difference(&st.overridable) {
                report
                    .overrides_dropped
                    .push((merged.name.clone(), f.clone()));
            }
            let held = (managed && setup).then_some(merged.enabled);
            if held != preference {
                crate::managed_projects::set_setup_preference(&mut tx, cur.id, held).await?;
            }
            if setup {
                merged.enabled = false;
                report.needs_setup.push(merged.name.clone());
            }
            let new_source = source(&st.key);
            if changed_fields(&cur.input(), &merged).is_empty()
                && kept == cur.overrides.fields
                && cur.source == new_source
            {
                continue;
            }
            let mut t = cur.clone();
            apply_input(&mut t, &merged);
            t.overrides.fields = kept;
            t.source = new_source;
            t.updated_at = ts;
            write_tool!(&mut *tx, &t);
            report.tools_updated.push(t.name.clone());
        }
        for (st, mut input) in fresh {
            let setup = needs_setup(st);
            let default = input.enabled;
            if setup {
                input.enabled = false;
                report.needs_setup.push(input.name.clone());
            }
            let t = new_tool_def(project_id, &input, source(&st.key));
            insert_tool!(&mut *tx, &t);
            if managed && setup {
                crate::managed_projects::set_setup_preference(&mut tx, t.id, Some(default)).await?;
            }
            report.tools_created.push(t.name.clone());
        }

        // Auth configs and connections the version dropped, once unused.
        let mut gone: Vec<&AuthConfig> = existing_auths
            .values()
            .filter(|a| !auth_ids.contains_key(&a.name))
            .collect();
        gone.sort_by(|a, b| a.name.cmp(&b.name));
        for a in gone {
            let done = sqlx::query(
                "DELETE FROM auth_configs WHERE id = $1 \
                 AND NOT EXISTS (SELECT 1 FROM tools WHERE auth_ref = $1)",
            )
            .bind(a.id.to_string())
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if done > 0 {
                report.auths.removed.push(a.name.clone());
            }
        }
        let mut gone: Vec<&DbConnection> = existing_conns
            .values()
            .filter(|c| !conn_ids.contains_key(&c.name))
            .collect();
        gone.sort_by(|a, b| a.name.cmp(&b.name));
        for c in gone {
            let done = sqlx::query(
                "DELETE FROM db_connections WHERE id = $1 \
                 AND NOT EXISTS (SELECT 1 FROM tools WHERE connection_ref = $1)",
            )
            .bind(c.id.to_string())
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if done > 0 {
                report.connections.removed.push(c.name.clone());
            }
        }

        // 3. Resources and prompts become the version's.
        let resources: Vec<ResourceDef> =
            sqlx::query_as::<_, crate::context::ResourceRow>(&format!(
                "SELECT {} FROM resources WHERE project_id = $1",
                crate::context::RESOURCE_COLUMNS
            ))
            .bind(&pid)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(ResourceDef::try_from)
            .collect::<Result<_, _>>()?;
        let wanted: BTreeSet<&str> = s.resources.iter().map(|r| r.name.as_str()).collect();
        for r in resources
            .iter()
            .filter(|r| !wanted.contains(r.name.as_str()))
        {
            sqlx::query("DELETE FROM resources WHERE id = $1")
                .bind(r.id.to_string())
                .execute(&mut *tx)
                .await?;
            report.resources.removed.push(r.name.clone());
        }
        for r in s.resources {
            match resources.iter().find(|x| x.name == r.name) {
                Some(cur) if &cur.input() == r => report.resources.kept.push(r.name.clone()),
                Some(cur) => {
                    sqlx::query(
                        "UPDATE resources SET description = $1, mime_type = $2, content = $3, updated_at = $4 \
                         WHERE id = $5",
                    )
                    .bind(&r.description)
                    .bind(&r.mime_type)
                    .bind(&r.content)
                    .bind(ts)
                    .bind(cur.id.to_string())
                    .execute(&mut *tx)
                    .await?;
                    report.resources.updated.push(r.name.clone());
                }
                None => {
                    sqlx::query(
                        "INSERT INTO resources (id, project_id, name, description, mime_type, content, created_at, updated_at) \
                         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                    )
                    .bind(Uuid::new_v4().to_string())
                    .bind(&pid)
                    .bind(&r.name)
                    .bind(&r.description)
                    .bind(&r.mime_type)
                    .bind(&r.content)
                    .bind(ts)
                    .bind(ts)
                    .execute(&mut *tx)
                    .await?;
                    report.resources.created.push(r.name.clone());
                }
            }
        }

        let prompts: Vec<PromptDef> = sqlx::query_as::<_, crate::context::PromptRow>(&format!(
            "SELECT {} FROM prompts WHERE project_id = $1",
            crate::context::PROMPT_COLUMNS
        ))
        .bind(&pid)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(PromptDef::try_from)
        .collect::<Result<_, _>>()?;
        let wanted: BTreeSet<&str> = s.prompts.iter().map(|p| p.name.as_str()).collect();
        for p in prompts.iter().filter(|p| !wanted.contains(p.name.as_str())) {
            sqlx::query("DELETE FROM prompts WHERE id = $1")
                .bind(p.id.to_string())
                .execute(&mut *tx)
                .await?;
            report.prompts.removed.push(p.name.clone());
        }
        for p in s.prompts {
            let args = to_json(&p.arguments);
            match prompts.iter().find(|x| x.name == p.name) {
                Some(cur) if &cur.input() == p => report.prompts.kept.push(p.name.clone()),
                Some(cur) => {
                    sqlx::query(
                        "UPDATE prompts SET description = $1, arguments = $2, template = $3, updated_at = $4 \
                         WHERE id = $5",
                    )
                    .bind(&p.description)
                    .bind(&args)
                    .bind(&p.template)
                    .bind(ts)
                    .bind(cur.id.to_string())
                    .execute(&mut *tx)
                    .await?;
                    report.prompts.updated.push(p.name.clone());
                }
                None => {
                    sqlx::query(
                        "INSERT INTO prompts (id, project_id, name, description, arguments, template, created_at, updated_at) \
                         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                    )
                    .bind(Uuid::new_v4().to_string())
                    .bind(&pid)
                    .bind(&p.name)
                    .bind(&p.description)
                    .bind(&args)
                    .bind(&p.template)
                    .bind(ts)
                    .bind(ts)
                    .execute(&mut *tx)
                    .await?;
                    report.prompts.created.push(p.name.clone());
                }
            }
        }

        // 4. Chains that call a tool the project no longer has.
        let after: Vec<ToolDef> = sqlx::query_as::<_, crate::tools::ToolRow>(&format!(
            "SELECT {} FROM tools WHERE project_id = $1 ORDER BY name",
            crate::tools::COLUMNS
        ))
        .bind(&pid)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(ToolDef::try_from)
        .collect::<Result<_, _>>()?;
        // A chain can't call a disabled tool either.
        let names: BTreeSet<&str> = after
            .iter()
            .filter(|t| t.enabled)
            .map(|t| t.name.as_str())
            .collect();
        for t in &after {
            if let ToolKind::Chain(c) = &t.kind {
                if c.steps.iter().any(|st| !names.contains(st.tool.as_str())) {
                    report.broken_chains.push(t.name.clone());
                }
            }
        }

        // 5. The instance's new version and variables.
        sqlx::query(
            "UPDATE template_instances SET version = $2, variables = $3, updated_at = $4 WHERE project_id = $1",
        )
        .bind(&pid)
        .bind(s.version)
        .bind(to_json(s.variables))
        .bind(ts)
        .execute(&mut *tx)
        .await?;

        if s.dry_run {
            // Dropping the transaction rolls it back.
            return Ok(report);
        }
        tx.commit().await?;
        Ok(report)
    }
}
