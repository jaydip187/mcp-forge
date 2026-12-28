//! CLI definition and config resolution. Precedence: CLI flag > env var > default
//! (clap's `env` support handles the first two).

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::security::{Security, MIN_TOKEN_LEN};

pub const DEFAULT_BIND: &str = "127.0.0.1:7410";
pub const DATA_DIR_NAME: &str = ".mcp-forge";

#[derive(Debug, Parser)]
#[command(
    name = "mcp-forge",
    version,
    about = "Turn HTTP APIs and SQL databases into MCP tools"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

// Parsed once at startup; boxing `Serve` would buy nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the web UI, REST API and MCP streamable-HTTP endpoints.
    Serve(ServeArgs),
    /// Serve one project's tools over MCP stdio.
    Stdio(StdioArgs),
    /// Write a project's auth configs and tools as YAML (secrets stay references).
    Export(ExportArgs),
    /// Load auth configs and tools from a YAML file into a project.
    Import(ImportArgs),
    /// Manage accounts for the web UI (works on the data directory directly,
    /// so it also recovers a forgotten password).
    User(UserArgs),
    /// Manage hosted dashboard accounts directly in Postgres.
    Operator(OperatorArgs),
    /// Create or update the hosted-mode Postgres schema.
    Migrate(MigrateArgs),
}

#[derive(Debug, Args)]
pub struct MigrateArgs {
    /// Postgres URL of the schema owner (not the app or operator role).
    #[arg(long, env = "MCP_FORGE_MIGRATE_DATABASE_URL", hide_env_values = true)]
    pub database_url: String,
}

#[derive(Debug, Args)]
pub struct OperatorArgs {
    #[command(subcommand)]
    pub action: OperatorAction,
    #[command(flatten)]
    pub common: CommonArgs,
    /// App role Postgres URL. Defaults to the setting in hosted.json.
    #[arg(
        long,
        env = "MCP_FORGE_DATABASE_URL",
        hide_env_values = true,
        global = true
    )]
    pub database_url: Option<String>,
    /// Operator role Postgres URL. Defaults to the setting in hosted.json.
    #[arg(
        long,
        env = "MCP_FORGE_OPERATOR_DATABASE_URL",
        hide_env_values = true,
        global = true
    )]
    pub operator_database_url: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum OperatorAction {
    /// Create a dashboard operator with explicit permissions.
    Add {
        username: String,
        /// Grant every current operator scope.
        #[arg(long, required_unless_present = "scope", conflicts_with = "scope")]
        admin: bool,
        /// Grant one operator scope. Repeat for additional permissions.
        #[arg(long)]
        scope: Vec<String>,
        /// Read the password from the first line of stdin instead of prompting.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Set a new password and end all dashboard sessions.
    Passwd {
        username: String,
        /// Read the password from the first line of stdin instead of prompting.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Disable sign-in and end all dashboard sessions.
    Disable { username: String },
}

/// Which product `serve` runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    /// One operator, SQLite data directory, web UI.
    #[default]
    SelfHosted,
    /// Many tenants on Postgres; MCP and operator API only.
    Hosted,
}

#[derive(Debug, Args)]
pub struct UserArgs {
    #[command(subcommand)]
    pub action: UserAction,
    #[command(flatten)]
    pub common: CommonArgs,
}

#[derive(Debug, Subcommand)]
pub enum UserAction {
    /// Create an account.
    Add {
        username: String,
        /// Read the password from the first line of stdin instead of prompting.
        #[arg(long)]
        password_stdin: bool,
        /// `admin` (everything) or `member` (only projects granted in the web UI).
        #[arg(long, default_value = "admin", value_parser = ["admin", "member"])]
        role: String,
    },
    /// Set a new password; signs the account out everywhere.
    Passwd {
        username: String,
        /// Read the password from the first line of stdin instead of prompting.
        #[arg(long)]
        password_stdin: bool,
    },
    /// List accounts.
    List,
    /// Delete an account and end its sessions.
    Remove { username: String },
}

#[derive(Debug, Args)]
pub struct ExportArgs {
    /// Slug of the project to export.
    #[arg(long)]
    pub project: String,
    /// Write to this file instead of stdout.
    #[arg(long, short)]
    pub out: Option<PathBuf>,
    #[command(flatten)]
    pub common: CommonArgs,
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    /// Slug of the project to import into; created if it doesn't exist.
    #[arg(long)]
    pub project: String,
    /// YAML file to read; `-` or omitted reads stdin.
    pub file: Option<PathBuf>,
    /// What to do when a tool or auth config with the same name exists.
    #[arg(long, value_enum, default_value_t = OnConflict::Fail)]
    pub on_conflict: OnConflict,
    /// Allow importing database connections with `full_access` (agents may
    /// change and delete data with SQL they write).
    #[arg(long)]
    pub confirm_full_access: bool,
    #[command(flatten)]
    pub common: CommonArgs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OnConflict {
    /// Abort without changing anything.
    Fail,
    /// Keep what's there.
    Skip,
    /// Overwrite with the file's version.
    Replace,
}

#[derive(Debug, Args)]
pub struct CommonArgs {
    /// Directory holding the internal database [default: ~/.mcp-forge]
    #[arg(long, env = "MCP_FORGE_DATA_DIR", global = true)]
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Address to listen on.
    #[arg(long, env = "MCP_FORGE_BIND", default_value = DEFAULT_BIND)]
    pub bind: SocketAddr,
    /// Bearer token required on /api and /mcp. Mandatory when --bind is not a
    /// loopback address. Prefer the env var: flags show up in process lists.
    #[arg(long, env = "MCP_FORGE_ADMIN_TOKEN", hide_env_values = true)]
    pub admin_token: Option<String>,
    /// Refuse tool calls, OAuth token requests and spec fetches to private,
    /// loopback, link-local and cloud-metadata addresses. Recommended when
    /// people other than you can edit tools. Database hosts aren't covered.
    #[arg(long, env = "MCP_FORGE_BLOCK_PRIVATE_EGRESS")]
    pub block_private_egress: bool,
    /// Let apps connect with a client ID document: their client ID is an https
    /// address this server reads. Turn it off when this server can't reach
    /// the internet; apps then register themselves.
    #[arg(long, env = "MCP_FORGE_CLIENT_ID_DOCUMENTS", value_enum, default_value_t = Switch::On)]
    pub client_id_documents: Switch,
    #[command(flatten)]
    pub common: CommonArgs,
    /// Also write the log to a new file each day (UTC), up to 100 MB a day.
    #[arg(long, env = "MCP_FORGE_LOG_FILES", value_enum, default_value_t = Switch::On)]
    pub log_files: Switch,
    /// Directory for the log files [default: `logs` in the data directory]
    #[arg(long, env = "MCP_FORGE_LOG_DIR")]
    pub log_dir: Option<PathBuf>,
    /// Delete log files older than this many days.
    #[arg(long, env = "MCP_FORGE_LOG_KEEP_DAYS", default_value_t = 14)]
    pub log_keep_days: u32,
    /// Start the server again after a crash. Not needed where something else
    /// does that, such as Docker's restart policy or systemd.
    #[arg(long, env = "MCP_FORGE_RESTART_ON_CRASH")]
    pub restart_on_crash: bool,
    /// Forces a mode. Without it, hosted settings (such as
    /// MCP_FORGE_DATABASE_URL) or `hosted.json` in the data directory mean
    /// hosted, and anything else self-hosted.
    #[arg(long, env = "MCP_FORGE_MODE", value_enum)]
    pub mode: Option<Mode>,
    #[command(flatten)]
    pub hosted: crate::hosted::HostedArgs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
}

/// Which mode `serve` runs: a forced mode, else hosted when any hosted
/// database URL is given or an upgrade wrote `hosted.json`, else self-hosted.
pub fn select_mode(
    forced: Option<Mode>,
    args: &crate::hosted::HostedArgs,
    file: Option<&crate::hosted::state_file::HostedFile>,
) -> Mode {
    if let Some(m) = forced {
        return m;
    }
    if args.database_url.is_some() || args.operator_database_url.is_some() || file.is_some() {
        Mode::Hosted
    } else {
        Mode::SelfHosted
    }
}

impl ServeArgs {
    /// Reads client ID documents; `None` when that is turned off.
    pub fn client_docs(&self) -> Option<crate::client_docs::ClientDocs> {
        (self.client_id_documents == Switch::On).then(crate::client_docs::ClientDocs::guarded)
    }

    /// Where to write log files; `None` when they are off.
    pub fn log_folder(&self) -> anyhow::Result<Option<PathBuf>> {
        if self.log_files == Switch::Off {
            return Ok(None);
        }
        if let Some(dir) = &self.log_dir {
            return Ok(Some(dir.clone()));
        }
        Ok(Some(self.common.resolve_data_dir()?.join("logs")))
    }

    /// Security settings for this bind, or an error if they'd be unsafe.
    pub fn security(&self) -> anyhow::Result<Security> {
        let loopback = self.bind.ip().is_loopback();
        if let Some(t) = &self.admin_token {
            if t.len() < MIN_TOKEN_LEN {
                anyhow::bail!("--admin-token must be at least {MIN_TOKEN_LEN} characters");
            }
        } else if !loopback {
            anyhow::bail!(
                "binding to non-loopback address {} requires --admin-token (or MCP_FORGE_ADMIN_TOKEN)",
                self.bind
            );
        }
        Ok(Security {
            admin_token: self.admin_token.as_deref().map(Into::into),
            loopback_hosts_only: loopback,
            require_login: true,
        })
    }
}

#[derive(Debug, Args)]
pub struct StdioArgs {
    /// Slug of the project whose tools to expose.
    #[arg(long, env = "MCP_FORGE_PROJECT")]
    pub project: String,
    /// Refuse tool calls, OAuth token requests and spec fetches to private,
    /// loopback, link-local and cloud-metadata addresses. Recommended when
    /// people other than you can edit tools. Database hosts aren't covered.
    #[arg(long, env = "MCP_FORGE_BLOCK_PRIVATE_EGRESS")]
    pub block_private_egress: bool,
    #[command(flatten)]
    pub common: CommonArgs,
}

impl CommonArgs {
    /// Resolves the data directory, falling back to `~/.mcp-forge`.
    pub fn resolve_data_dir(&self) -> anyhow::Result<PathBuf> {
        if let Some(dir) = &self.data_dir {
            return Ok(dir.clone());
        }
        home_dir()
            .map(|h| h.join(DATA_DIR_NAME))
            .ok_or_else(|| anyhow::anyhow!("cannot determine home directory; pass --data-dir"))
    }
}

fn home_dir() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
#[path = "../tests/unit/config.rs"]
mod tests;
