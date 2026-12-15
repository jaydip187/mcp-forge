//! `{data_dir}/hosted.json`: the hosted settings an upgrade wrote. Its
//! presence makes `serve` start in hosted mode; flags and env vars still
//! win field by field. It holds the two role URLs (with their passwords),
//! so it is readable by its owner only.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::HostedArgs;

pub const FILE_NAME: &str = "hosted.json";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct HostedFile {
    pub version: u32,
    pub database_url: String,
    pub operator_database_url: String,
    pub kms: String,
    pub base_domain: String,
    pub public_scheme: String,
    pub ui: String,
    pub default_tenant: String,
    pub upgraded_at: DateTime<Utc>,
    pub upgraded_from: PathBuf,
}

/// The file in `data_dir`, or `None` when there is none.
pub fn load(data_dir: &Path) -> anyhow::Result<Option<HostedFile>> {
    let path = data_dir.join(FILE_NAME);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let raw: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    let version = raw.get("version").and_then(serde_json::Value::as_u64);
    if version != Some(u64::from(VERSION)) {
        anyhow::bail!(
            "{} has version {}; this mcp-forge reads version {VERSION}",
            path.display(),
            version.map_or_else(|| "none".to_owned(), |v| v.to_string())
        );
    }
    let f = serde_json::from_value(raw).with_context(|| format!("parsing {}", path.display()))?;
    Ok(Some(f))
}

/// Writes the file atomically (a temporary file, then a rename), readable
/// by its owner only.
pub fn save(data_dir: &Path, f: &HostedFile) -> anyhow::Result<()> {
    let path = data_dir.join(FILE_NAME);
    let tmp = data_dir.join(format!("{FILE_NAME}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(f)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    owner_only(&tmp)?;
    std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Restricts `path` to its owner.
pub fn owner_only(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").context("USERNAME is not set")?;
        let out = std::process::Command::new("icacls")
            .arg(path)
            .args(["/inheritance:r", "/grant:r"])
            .arg(format!("{user}:F"))
            .output()
            .context("running icacls")?;
        if !out.status.success() {
            anyhow::bail!(
                "restricting {}: {}",
                path.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
    }
    Ok(())
}

/// Fills the settings flags and env vars left unset. `public_scheme` and
/// `ui` count as unset while they hold clap's defaults.
pub fn apply(args: &mut HostedArgs, f: &HostedFile) {
    fn fill(slot: &mut Option<String>, v: &str) {
        if slot.is_none() {
            *slot = Some(v.to_owned());
        }
    }
    fill(&mut args.database_url, &f.database_url);
    fill(&mut args.operator_database_url, &f.operator_database_url);
    fill(&mut args.kms, &f.kms);
    fill(&mut args.base_domain, &f.base_domain);
    fill(&mut args.default_tenant, &f.default_tenant);
    if matches!(args.public_scheme.as_str(), "" | "https") {
        args.public_scheme = f.public_scheme.clone();
    }
    if matches!(args.ui.as_str(), "" | "portal") {
        args.ui = f.ui.clone();
    }
}

#[cfg(test)]
#[path = "../../tests/unit/state_file.rs"]
mod tests;
