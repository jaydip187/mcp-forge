//! Applying template versions to instances: render with the instance's
//! variables, check the tenant's policy, sync, and record the outcome.

use std::collections::{BTreeMap, BTreeSet};

use forge_core::{TemplateVersion, Tenant, VersionStatus};
use forge_hosted::policy::{check_bundle, PolicyReport};
use forge_store::{StoreError, SyncReport, SyncTool, TemplateSync};
use serde_json::json;
use uuid::Uuid;

use super::doc::{check_vars, parse_template, render, tool_overridable};
use crate::hosted::operator_api::{shape_check, OpError, OpResult};
use crate::hosted::HostedState;

/// What applying a version did.
pub struct Applied {
    pub report: SyncReport,
    pub policy: PolicyReport,
}

/// Renders `version` with `vars` for `tenant` and syncs the project's
/// instance to it.
pub(crate) async fn sync_instance(
    state: &HostedState,
    tenant: &Tenant,
    project_id: Uuid,
    version: &TemplateVersion,
    vars: &BTreeMap<String, String>,
    keep_removed: bool,
    dry_run: bool,
) -> OpResult<Applied> {
    let document = version
        .document
        .as_deref()
        .ok_or_else(|| OpError::Internal("template version loaded without its document".into()))?;
    let doc = parse_template(document)?;
    let filled = check_vars(&doc, vars)?;
    let mut bundle = render(&doc, &filled)?;
    shape_check(&bundle)?;
    let ts = state.store.tenant(tenant.id);
    let set: BTreeSet<String> = ts
        .list_secrets()
        .await?
        .into_iter()
        .map(|x| x.name)
        .collect();
    let policy = check_bundle(
        &mut bundle.auth_configs,
        &mut bundle.db_connections,
        &mut bundle.tools,
        &tenant.policy,
        &set,
    )
    .map_err(OpError::Policy)?;
    crate::bundle::check_sql_tools(&ts, project_id, &bundle).await?;
    let tools: Vec<SyncTool> = bundle
        .tools
        .iter()
        .map(|bt| {
            let key = bt.key.clone().unwrap_or_else(|| bt.input.name.clone());
            SyncTool {
                overridable: tool_overridable(&doc, &key, &bt.input.kind),
                needs_setup: policy.needs_setup.contains(&bt.input.name),
                key,
                input: bt.input.clone(),
                auth: bt.auth.clone(),
                connection: bt.connection.clone(),
            }
        })
        .collect();
    let report = ts
        .sync_template(
            project_id,
            &TemplateSync {
                template_id: version.template_id,
                version: version.version,
                variables: vars,
                auths: &bundle.auth_configs,
                conns: &bundle.db_connections,
                tools: &tools,
                resources: &bundle.resources,
                prompts: &bundle.prompts,
                keep_removed,
                dry_run,
            },
        )
        .await?;
    if !dry_run {
        state.changes.notify(project_id);
    }
    Ok(Applied { report, policy })
}

/// A version an instance may move to: published.
pub(crate) fn require_published(v: TemplateVersion) -> OpResult<TemplateVersion> {
    if v.status == VersionStatus::Draft {
        return Err(StoreError::Conflict(format!(
            "version {} is a draft; publish it first",
            v.version
        ))
        .into());
    }
    Ok(v)
}

/// Moves a project's instance to version `to` (the latest published one
/// when `None`; an older one is a rollback), with `vars_patch` merged into
/// its variables. Records the attempt, failed or not, unless `dry_run`.
/// Returns the versions it moved from and to.
pub async fn apply_update(
    state: &HostedState,
    tenant: &Tenant,
    project_id: Uuid,
    to: Option<i32>,
    vars_patch: Option<BTreeMap<String, String>>,
    by: &str,
    dry_run: bool,
) -> OpResult<(i32, i32, Applied)> {
    let ts = state.store.tenant(tenant.id);
    let inst = ts
        .instance_for_project(project_id)
        .await?
        .ok_or(StoreError::NotFound("template instance"))?;
    let op = state.store.operator();
    let version = match to {
        Some(n) => op.get_version(inst.template_id, n).await?,
        None => op
            .latest_published(inst.template_id)
            .await?
            .ok_or_else(|| StoreError::Conflict("the template has no published version".into()))?,
    };
    let version = require_published(version)?;
    let mut vars = inst.variables.clone();
    vars.extend(vars_patch.unwrap_or_default());
    let result = sync_instance(
        state,
        tenant,
        project_id,
        &version,
        &vars,
        inst.keep_removed,
        dry_run,
    )
    .await;
    if !dry_run {
        let (ok, report) = match &result {
            Ok(a) => (true, json!(a.report)),
            Err(e) => (false, e.describe()),
        };
        ts.record_update(
            inst.id,
            Some(inst.version),
            version.version,
            ok,
            &report,
            by,
        )
        .await?;
    }
    if let Err(e) = &result {
        tracing::info!(tenant = %tenant.slug, project = %project_id, to = version.version, error = %e.describe(), "template update failed");
    }
    Ok((inst.version, version.version, result?))
}

/// Instances an auto rollout updates per batch.
pub const ROLLOUT_BATCH: usize = 20;

/// Which templates are rolling out; a trigger while one runs asks for one
/// more pass after it.
#[derive(Debug, Default)]
pub struct Rollouts {
    /// Template id → another pass requested.
    running: std::sync::Mutex<std::collections::HashMap<Uuid, bool>>,
}

impl Rollouts {
    fn lock(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<Uuid, bool>> {
        self.running.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// True when the caller should start a run.
    fn begin(&self, id: Uuid) -> bool {
        let mut m = self.lock();
        match m.get_mut(&id) {
            Some(again) => {
                *again = true;
                false
            }
            None => {
                m.insert(id, false);
                true
            }
        }
    }

    /// True when another pass was asked for while this one ran.
    fn finish(&self, id: Uuid) -> bool {
        let mut m = self.lock();
        if m.get(&id) == Some(&true) {
            m.insert(id, false);
            true
        } else {
            m.remove(&id);
            false
        }
    }

    pub fn is_running(&self, id: Uuid) -> bool {
        self.lock().contains_key(&id)
    }
}

/// Starts (or queues one more pass of) the rollout of `template_id`'s
/// latest published version, in the background.
pub fn trigger(state: &HostedState, template_id: Uuid) {
    if !state.rollouts.begin(template_id) {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = run(&state, template_id).await {
                tracing::error!(template = %template_id, error = %e, "template rollout failed");
            }
            if !state.rollouts.finish(template_id) {
                break;
            }
        }
    });
}

/// After a restart: finishes rollouts that were cut short.
pub fn catch_up(state: &HostedState) {
    let state = state.clone();
    tokio::spawn(async move {
        match state.store.operator().list_templates().await {
            Ok(list) => {
                for t in list {
                    trigger(&state, t.id);
                }
            }
            Err(e) => tracing::error!(error = %e, "could not list templates to resume rollouts"),
        }
    });
}

/// One pass: every instance following auto that is behind the latest
/// published version is updated, in batches. A failing instance is
/// recorded (by `apply_update`) and skipped.
pub async fn run(state: &HostedState, template_id: Uuid) -> Result<(), StoreError> {
    let op = state.store.operator();
    let Some(latest) = op.latest_published(template_id).await? else {
        return Ok(());
    };
    let behind = op.instances_behind(template_id, latest.version).await?;
    if behind.is_empty() {
        return Ok(());
    }
    tracing::info!(template = %template_id, version = latest.version, instances = behind.len(), "template rollout started");
    let (mut ok, mut failed) = (0usize, 0usize);
    for batch in behind.chunks(ROLLOUT_BATCH) {
        for (tenant_id, inst) in batch {
            if state.shutdown.is_cancelled() {
                return Ok(());
            }
            let tenant = match op.get_tenant(*tenant_id).await {
                Ok(t) if t.status == forge_core::TenantStatus::Active => t,
                Ok(_) | Err(StoreError::NotFound(_)) => continue,
                Err(e) => return Err(e),
            };
            match apply_update(
                state,
                &tenant,
                inst.project_id,
                Some(latest.version),
                None,
                "rollout",
                false,
            )
            .await
            {
                Ok(_) => ok += 1,
                Err(_) => failed += 1,
            }
        }
        tokio::task::yield_now().await;
    }
    tracing::info!(template = %template_id, version = latest.version, ok, failed, "template rollout finished");
    Ok(())
}
