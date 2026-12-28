//! `/api/upgrade` (self-hosted admins): start the hosted upgrade, follow
//! its steps, clean up after a failure. After success the first status read
//! returns the report (including any replacement MCP keys) and, two seconds later, the
//! server restarts into hosted mode.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::{FromRequestParts, State};
use axum::http::{header::AUTHORIZATION, request::Parts, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use forge_mcp::fault::{catch, with_ref, Crashed, ErrorRef};
use forge_store::StoreError;
use serde::Serialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Created, StepId, StepState, StepStatus, UpgradeError, UpgradeInput, UpgradeReport};
use crate::api::{ApiError, ApiJson};
use crate::login::CurrentUser;
use crate::AppState;

/// How long after the report is read the server restarts, so the page
/// can show it first.
const RESTART_DELAY: Duration = Duration::from_secs(2);

/// Starts the server again after a successful upgrade.
pub trait Restarter: Send + Sync {
    fn restart(&self);
}

/// For servers not run by `mcp-forge serve`: asks for a manual restart.
pub struct ManualRestart;

impl Restarter for ManualRestart {
    fn restart(&self) {
        tracing::warn!("the hosted upgrade finished: restart mcp-forge to start in hosted mode");
    }
}

/// Stops the listener; `serve` then starts a new copy of the process with
/// the same arguments (the port is free by then) and exits.
#[derive(Clone, Default)]
pub struct ProcessRestarter {
    pub requested: CancellationToken,
}

impl Restarter for ProcessRestarter {
    fn restart(&self) {
        tracing::info!("restarting into hosted mode");
        self.requested.cancel();
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Idle,
    Running,
    Failed,
    Succeeded,
}

#[derive(Default)]
struct Slot {
    phase: Phase,
    steps: Vec<StepState>,
    /// Kept until read once.
    report: Option<UpgradeReport>,
    input: Option<UpgradeInput>,
    created: Created,
}

/// The one upgrade a server runs.
#[derive(Default)]
pub struct Upgrades {
    slot: Mutex<Slot>,
    fail_at: Mutex<Option<StepId>>,
}

impl Upgrades {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().expect("upgrade lock")
    }

    /// Tests only: the next run fails on reaching `step`.
    #[doc(hidden)]
    pub fn fail_at(&self, step: Option<StepId>) {
        *self.fail_at.lock().expect("upgrade lock") = step;
    }

    fn record(&self, s: StepState) {
        let mut g = self.lock();
        match g.steps.iter_mut().find(|x| x.id == s.id) {
            Some(x) => *x = s,
            None => g.steps.push(s),
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new().route("/upgrade", get(status).post(start).delete(clean))
}

fn conflict(msg: &str) -> ApiError {
    ApiError::Store(StoreError::Conflict(msg.into()))
}

/// The guard bypasses session lookup for an accepted bearer. If both
/// reach us, the credential failed and must not borrow the cookie.
struct UpgradeAuth(Option<Uuid>);

impl FromRequestParts<AppState> for UpgradeAuth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, ApiError> {
        let current = parts.extensions.get::<CurrentUser>();
        match (current, parts.headers.contains_key(AUTHORIZATION)) {
            (Some(current), false) => Ok(Self(Some(current.user.id))),
            (None, true) if s.security.admin_token.is_some() => Ok(Self(None)),
            _ => Err(ApiError::Forbidden),
        }
    }
}

async fn start(
    State(s): State<AppState>,
    UpgradeAuth(initiator): UpgradeAuth,
    ApiJson(mut input): ApiJson<UpgradeInput>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let errs = super::input_errors(&input);
    if !errs.is_empty() {
        return Err(StoreError::Validation(errs).into());
    }
    let Some(dir) = s.data_dir.clone() else {
        return Err(ApiError::BadRequest(
            "this server has no data directory to upgrade".into(),
        ));
    };
    input.fail_at = *s.upgrade.fail_at.lock().expect("upgrade lock");
    let steps = {
        let mut g = s.upgrade.lock();
        match g.phase {
            Phase::Running => return Err(conflict("an upgrade is already running")),
            Phase::Succeeded => {
                return Err(conflict(
                    "this install was upgraded; it restarts into hosted mode",
                ))
            }
            Phase::Failed if g.created != Created::default() => {
                return Err(conflict("clean up the failed upgrade first"))
            }
            Phase::Idle | Phase::Failed => {}
        }
        *g = Slot {
            phase: Phase::Running,
            steps: StepId::ALL
                .iter()
                .map(|&id| StepState {
                    id,
                    status: StepStatus::Pending,
                    message: None,
                })
                .collect(),
            report: None,
            input: Some(input.clone()),
            created: Created::default(),
        };
        g.steps.clone()
    };
    let st = s.clone();
    tokio::spawn(async move {
        let up = st.upgrade.clone();
        let admin_token = st.security.admin_token.is_some();
        let made = Mutex::default();
        let run = super::run_noting(
            input,
            &st.store,
            &dir,
            admin_token,
            initiator,
            &made,
            |step| up.record(step),
        );
        finish(&up, &made, run).await;
    });
    Ok((StatusCode::ACCEPTED, Json(json!({ "steps": steps }))))
}

/// Waits for the upgrade and keeps how it ended, and what it had `made`.
async fn finish(
    up: &Upgrades,
    made: &Mutex<Created>,
    run: impl std::future::Future<Output = Result<UpgradeReport, UpgradeError>>,
) {
    let reference = ErrorRef::new();
    let r = with_ref(reference.clone(), catch(run)).await;
    let mut g = up.lock();
    match r {
        Ok(Ok(report)) => {
            tracing::info!("hosted upgrade finished");
            g.phase = Phase::Succeeded;
            g.report = Some(report);
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "hosted upgrade failed");
            g.phase = Phase::Failed;
            g.created = e.created;
        }
        // Logged where it happened.
        Err(Crashed) => {
            g.phase = Phase::Failed;
            g.created = *made.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(s) = g.steps.iter_mut().find(|s| s.status == StepStatus::Running) {
                s.status = StepStatus::Failed;
                s.message = Some(format!("Something went wrong. Reference {reference}."));
            }
        }
    }
}

async fn status(State(s): State<AppState>, _: UpgradeAuth) -> Json<Value> {
    let (phase, steps, report) = {
        let mut g = s.upgrade.lock();
        let report = g.report.take();
        (g.phase, g.steps.clone(), report)
    };
    if report.is_some() {
        let r = s.restarter.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RESTART_DELAY).await;
            r.restart();
        });
    }
    Json(json!({
        "state": phase,
        "steps": steps,
        "report": report,
        "hostname": machine_name(),
    }))
}

/// This machine's name, for the form's default tenant; empty if unknown.
fn machine_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|n| !n.trim().is_empty()))
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|n| n.trim().to_owned())
        })
        .unwrap_or_default()
}

async fn clean(State(s): State<AppState>, _: UpgradeAuth) -> Result<Json<Value>, ApiError> {
    let (input, created) = {
        let g = s.upgrade.lock();
        match (&g.phase, &g.input) {
            (Phase::Failed, Some(i)) => (i.clone(), g.created),
            _ => return Err(conflict("there is no failed upgrade to clean up")),
        }
    };
    let Some(dir) = s.data_dir.clone() else {
        return Err(ApiError::BadRequest(
            "this server has no data directory".into(),
        ));
    };
    super::clean_up(&input, &dir, &created)
        .await
        .map_err(ApiError::BadGateway)?;
    *s.upgrade.lock() = Slot::default();
    Ok(Json(json!({ "state": Phase::Idle })))
}

/// The restarter `AppState` starts with.
pub(crate) fn default_restarter() -> Arc<dyn Restarter> {
    Arc::new(ManualRestart)
}

#[cfg(test)]
#[path = "../../tests/unit/upgrade_api.rs"]
mod tests;
