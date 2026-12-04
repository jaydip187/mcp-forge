//! Per-project cache of what MCP sessions read on every request: settings,
//! tools and DB connections.
//!
//! Writes through this process call [`crate::ChangeBus::notify`], which
//! invalidates the project's entry at once. Writes from elsewhere (the CLI,
//! another process on the same database) are caught by comparing
//! [`Store::project_fingerprint`] at most every [`RECHECK`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use forge_core::{DbConnection, ProjectSettings, ToolDef};
use forge_store::{StoreError, TenantStore};
use uuid::Uuid;

/// How long a snapshot is used before its fingerprint is checked again.
pub const RECHECK: Duration = Duration::from_secs(2);

/// Everything a session needs about its project, loaded together.
#[derive(Debug)]
pub struct ProjectSnapshot {
    pub settings: ProjectSettings,
    pub tools: Vec<ToolDef>,
    pub by_name: HashMap<String, ToolDef>,
    pub conns: HashMap<Uuid, DbConnection>,
    pub fingerprint: String,
}

#[derive(Default)]
struct Inner {
    /// Snapshot and when its fingerprint was last confirmed.
    entries: HashMap<Uuid, (Arc<ProjectSnapshot>, Instant)>,
    /// Bumped by `invalidate`, so a rebuild that started before a write
    /// can't store what it read.
    generations: HashMap<Uuid, u64>,
}

/// Shared by every session (clones share the cache).
#[derive(Clone)]
pub struct Snapshots {
    inner: Arc<Mutex<Inner>>,
    recheck: Duration,
}

impl Default for Snapshots {
    fn default() -> Self {
        Self::with_recheck(RECHECK)
    }
}

impl std::fmt::Debug for Snapshots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshots")
            .field("recheck", &self.recheck)
            .finish_non_exhaustive()
    }
}

impl Snapshots {
    /// A cache that confirms fingerprints every `recheck` (tests use zero).
    pub fn with_recheck(recheck: Duration) -> Self {
        Self {
            inner: Arc::default(),
            recheck,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("snapshot cache poisoned")
    }

    /// The project's current snapshot. Rebuilds aren't single-flight: two
    /// sessions missing at once both load, and the later one is kept.
    pub async fn get(
        &self,
        store: &TenantStore,
        project_id: Uuid,
    ) -> Result<Arc<ProjectSnapshot>, StoreError> {
        let (cached, generation) = {
            let inner = self.lock();
            let generation = inner.generations.get(&project_id).copied().unwrap_or(0);
            match inner.entries.get(&project_id) {
                Some((snap, checked)) if checked.elapsed() < self.recheck => {
                    return Ok(snap.clone())
                }
                Some((snap, _)) => (Some(snap.clone()), generation),
                None => (None, generation),
            }
        };
        // Taken before loading: a write during the load changes it again,
        // so the next check rebuilds.
        let fingerprint = store.project_fingerprint(project_id).await?;
        if let Some(snap) = cached.filter(|s| s.fingerprint == fingerprint) {
            self.store(project_id, generation, snap.clone());
            return Ok(snap);
        }
        let project = store.get_project(project_id).await?;
        let tools = store.list_tools(project_id).await?;
        let conns = store.list_connections(project_id).await?;
        let snap = Arc::new(ProjectSnapshot {
            settings: project.settings,
            by_name: tools.iter().map(|t| (t.name.clone(), t.clone())).collect(),
            tools,
            conns: conns.into_iter().map(|c| (c.id, c)).collect(),
            fingerprint,
        });
        self.store(project_id, generation, snap.clone());
        Ok(snap)
    }

    /// Keeps `snap` unless the project was invalidated since `generation`.
    fn store(&self, project_id: Uuid, generation: u64, snap: Arc<ProjectSnapshot>) {
        let mut inner = self.lock();
        if inner.generations.get(&project_id).copied().unwrap_or(0) == generation {
            inner.entries.insert(project_id, (snap, Instant::now()));
        }
    }

    /// Drops the project's snapshot; the next `get` loads it again.
    pub fn invalidate(&self, project_id: Uuid) {
        let mut inner = self.lock();
        inner.entries.remove(&project_id);
        *inner.generations.entry(project_id).or_default() += 1;
    }
}

#[cfg(test)]
#[path = "../tests/unit/snapshot.rs"]
mod tests;
