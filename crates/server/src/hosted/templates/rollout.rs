//! Applying template versions to instances: render with the instance's
//! variables, check the tenant's policy, sync, and record the outcome.

use std::collections::{BTreeMap, BTreeSet};

use forge_core::{TemplateVersion, Tenant, ValidationErrors, VersionStatus};
use forge_hosted::policy::{check_bundle, PolicyReport};
use forge_mcp::fault::{catch, with_ref, ErrorRef};
use forge_store::{StoreError, SyncReport, SyncTool, TemplateSync, STALE_INSTANCE};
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

/// Renders `version` for `tenant` and syncs the project's instance to it.
/// `vars` are the variables the instance keeps (a rollback may need ones
/// this version doesn't declare, so those are kept but not rendered);
/// `given` are the names the caller just supplied, which must be declared.
/// `expect` is the instance state the caller decided from.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn sync_instance(
    state: &HostedState,
    tenant: &Tenant,
    project_id: Uuid,
    version: &TemplateVersion,
    vars: &BTreeMap<String, String>,
    given: &BTreeSet<String>,
    keep_removed: bool,
    dry_run: bool,
    expect: Option<(i32, &BTreeMap<String, String>)>,
) -> OpResult<Applied> {
    let document = version
        .document
        .as_deref()
        .ok_or_else(|| OpError::Internal("template version loaded without its document".into()))?;
    let doc = parse_template(document)?;
    let mut errs = ValidationErrors::default();
    for name in given.iter().filter(|n| !doc.variables.contains_key(*n)) {
        errs.push(
            format!("variables.{name}"),
            "the template has no such variable",
        );
    }
    errs.into_result()?;
    let declared: BTreeMap<String, String> = vars
        .iter()
        .filter(|(k, _)| doc.variables.contains_key(*k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let filled = check_vars(&doc, &declared)?;
    let mut bundle = render(&doc, &filled)?;
    shape_check(&bundle)?;
    let ts = state.store.tenant(tenant.id);
    let set: BTreeSet<String> = ts
        .list_secrets()
        .await?
        .into_iter()
        .map(|x| x.name)
        .collect();
    // The policy check turns off tools whose secret is missing; the sync
    // needs what the template says.
    let defaults: Vec<bool> = bundle.tools.iter().map(|t| t.input.enabled).collect();
    let policy = check_bundle(
        &mut bundle.auth_configs,
        &mut bundle.db_connections,
        &mut bundle.tools,
        &tenant.policy,
        &set,
    )
    .map_err(OpError::Policy)?;
    crate::bundle::check_sql_tools(&ts, project_id, &bundle).await?;
    let secret_of = |bt: &forge_store::BundleTool| {
        let auth = bundle
            .auth_configs
            .iter()
            .find(|a| Some(&a.name) == bt.auth.as_ref())
            .map(|a| &a.secret_ref);
        let conn = || {
            bundle
                .db_connections
                .iter()
                .find(|c| Some(&c.name) == bt.connection.as_ref())
                .map(|c| &c.dsn_ref)
        };
        auth.or_else(conn).map(|r| r.name().to_owned())
    };
    let tools: Vec<SyncTool> = bundle
        .tools
        .iter()
        .zip(defaults)
        .map(|(bt, enabled)| {
            let key = bt.key.clone().unwrap_or_else(|| bt.input.name.clone());
            SyncTool {
                overridable: tool_overridable(&doc, &key, &bt.input.kind),
                needs_setup: policy.needs_setup.contains(&bt.input.name),
                secret: secret_of(bt),
                key,
                input: forge_core::ToolInput {
                    enabled,
                    ..bt.input.clone()
                },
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
                expect,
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
/// its variables (`None` unsets one). With `forward_only` (rollouts), an
/// instance already on that version or a newer one is left alone and
/// `None` is returned. Records the attempt, failed or not, unless
/// `dry_run`. Returns the versions it moved from and to.
#[allow(clippy::too_many_arguments)]
pub async fn apply_update(
    state: &HostedState,
    tenant: &Tenant,
    project_id: Uuid,
    to: Option<i32>,
    vars_patch: Option<BTreeMap<String, Option<String>>>,
    by: &str,
    dry_run: bool,
    forward_only: bool,
) -> OpResult<Option<(i32, i32, Applied)>> {
    let ts = state.store.tenant(tenant.id);
    let op = state.store.operator();
    let patch = vars_patch.unwrap_or_default();
    let given: BTreeSet<String> = patch
        .iter()
        .filter(|(_, v)| v.is_some())
        .map(|(k, _)| k.clone())
        .collect();
    // Decided from an unlocked read; the sync refuses if the instance
    // changed since, and this tries once more from the new state.
    let mut attempt = 0;
    loop {
        attempt += 1;
        let inst = ts
            .instance_for_project(project_id)
            .await?
            .ok_or(StoreError::NotFound("template instance"))?;
        let version = match to {
            Some(n) => op.get_version(inst.template_id, n).await?,
            None => op
                .latest_published(inst.template_id)
                .await?
                .ok_or_else(|| {
                    StoreError::Conflict("the template has no published version".into())
                })?,
        };
        let version = require_published(version)?;
        if forward_only && inst.version >= version.version {
            return Ok(None);
        }
        let mut vars = inst.variables.clone();
        for (k, v) in &patch {
            match v {
                Some(v) => vars.insert(k.clone(), v.clone()),
                None => vars.remove(k),
            };
        }
        let result = sync_instance(
            state,
            tenant,
            project_id,
            &version,
            &vars,
            &given,
            inst.keep_removed,
            dry_run,
            Some((inst.version, &inst.variables)),
        )
        .await;
        if attempt < 2
            && matches!(&result, Err(OpError::Store(StoreError::Conflict(m))) if m == STALE_INSTANCE)
        {
            continue;
        }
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
        return Ok(Some((inst.version, version.version, result?)));
    }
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
        passes(&state.rollouts, template_id, || run(&state, template_id)).await;
    });
}

/// Runs a rollout that has begun, and again while more passes are asked for.
async fn passes<E: std::fmt::Display, Fut>(rollouts: &Rollouts, id: Uuid, run: impl Fn() -> Fut)
where
    Fut: std::future::Future<Output = Result<(), E>>,
{
    loop {
        // A crash is logged where it happens. It must not leave the template
        // marked as running, or later versions would never roll out.
        if let Ok(Err(e)) = with_ref(ErrorRef::new(), catch(run())).await {
            tracing::error!(template = %id, error = %e, "template rollout failed");
        }
        if !rollouts.finish(id) {
            break;
        }
    }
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

/// Finishes updates that were cut short, on any node. Ones that failed wait
/// for a retry or the next version.
pub async fn resume(state: &HostedState) -> Result<(), StoreError> {
    for t in state.store.operator().list_templates().await? {
        // This node is on it already.
        if !state.rollouts.is_running(t.id) {
            pass(state, t.id, true).await?;
        }
    }
    Ok(())
}

/// A linked project left on its old version goes in the admin audit log.
async fn audit_failure(
    state: &HostedState,
    tenant: forge_core::TenantId,
    inst: &forge_core::Instance,
    version: i32,
    e: &OpError,
) -> Result<(), StoreError> {
    let ts = state.store.tenant(tenant);
    let Some(source) = ts.managed_source(inst.project_id).await? else {
        return Ok(());
    };
    state
        .store
        .operator()
        .record_audit(
            "system:rollout",
            "project.update_failed",
            Some(tenant),
            Some(&inst.project_id.to_string()),
            &json!({ "source_id": source, "version": version, "issue": e.describe() }),
        )
        .await?;
    Ok(())
}

/// One pass: every instance following auto that is behind the latest
/// published version is updated, in batches. A failing instance is
/// recorded (by `apply_update`) and skipped.
pub async fn run(state: &HostedState, template_id: Uuid) -> Result<(), StoreError> {
    pass(state, template_id, false).await
}

/// See [`run`]; with `skip_failed`, instances that already failed to reach
/// the latest version are left for a retry.
async fn pass(state: &HostedState, template_id: Uuid, skip_failed: bool) -> Result<(), StoreError> {
    let op = state.store.operator();
    let Some(latest) = op.latest_published(template_id).await? else {
        return Ok(());
    };
    let mut behind = op.instances_behind(template_id, latest.version).await?;
    // Staged: the stage first; everyone once this version is promoted.
    let staged = op
        .staged_instances_behind(template_id, latest.version)
        .await?;
    if !staged.is_empty() {
        let tpl = op.get_template(&template_id.to_string()).await?;
        let promoted = tpl.promoted_version.is_some_and(|p| p >= latest.version);
        let stage = tpl.stage.unwrap_or_default();
        behind.extend(staged.into_iter().filter_map(|(tenant, slug, inst)| {
            (promoted || forge_hosted::rollout::in_stage(template_id, tenant.0, &slug, &stage))
                .then_some((tenant, inst))
        }));
    }
    if skip_failed && !behind.is_empty() {
        let failed = op.instances_failed_at(template_id, latest.version).await?;
        behind.retain(|(_, inst)| !failed.contains(&inst.id));
    }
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
                true,
            )
            .await
            {
                Ok(Some(_)) => ok += 1,
                // Already there (another update got to it first).
                Ok(None) => {}
                Err(e) => {
                    failed += 1;
                    if let Err(e) = audit_failure(state, *tenant_id, inst, latest.version, &e).await
                    {
                        tracing::error!(error = %e, "could not record an admin audit entry");
                    }
                }
            }
        }
        tokio::task::yield_now().await;
    }
    tracing::info!(template = %template_id, version = latest.version, ok, failed, "template rollout finished");
    let slug = op
        .get_template(&template_id.to_string())
        .await
        .map(|t| t.slug)
        .unwrap_or_default();
    let now = chrono::Utc::now();
    let data = serde_json::json!({
        "template_id": template_id, "template": slug, "version": latest.version,
        "updated": ok, "failed": failed,
    });
    let key = format!(
        "template.rollout_completed:{template_id}:{}:{}",
        latest.version,
        now.timestamp_millis()
    );
    if let Err(e) =
        crate::hosted::webhooks::enqueue(state, "template.rollout_completed", data, &key).await
    {
        tracing::error!(error = %e, "could not queue template.rollout_completed");
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../tests/unit/rollout.rs"]
mod tests;
