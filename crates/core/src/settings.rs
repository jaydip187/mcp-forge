//! Per-project curation: which tools agents see, and how responses are shaped.

use serde::{Deserialize, Serialize};

use crate::tool::{HttpMethod, ToolDef, ToolKind};
use crate::validate::ValidationErrors;

pub const DEFAULT_MAX_RESPONSE_CHARS: u32 = 50_000;
pub const MIN_MAX_RESPONSE_CHARS: u32 = 500;
pub const MAX_MAX_RESPONSE_CHARS: u32 = 2_000_000;
pub const DEFAULT_CALL_LOG_DAYS: u32 = 30;
pub const MAX_CALL_LOG_DAYS: u32 = 365;
pub const DEFAULT_APPROVAL_TIMEOUT_SECS: u32 = 300;
pub const MIN_APPROVAL_TIMEOUT_SECS: u32 = 10;
pub const MAX_APPROVAL_TIMEOUT_SECS: u32 = 3_600;
pub const MAX_SERVER_NAME_CHARS: usize = 64;
pub const MAX_INSTRUCTIONS_CHARS: usize = 4_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSettings {
    /// Expose only GET, HEAD and OPTIONS tools.
    pub read_only: bool,
    /// If not empty, expose only tools with at least one of these tags.
    pub include_tags: Vec<String>,
    /// Hide tools with any of these tags.
    pub exclude_tags: Vec<String>,
    /// If not empty, expose only tools whose path matches one of these globs.
    pub include_paths: Vec<String>,
    /// Hide tools whose path matches any of these globs.
    pub exclude_paths: Vec<String>,
    /// Remove `null` fields from JSON responses.
    pub strip_nulls: bool,
    /// Longest response (in characters) handed to the agent.
    pub max_response_chars: u32,
    /// List only `search_tools` and `call_tool`; agents find tools by searching.
    pub tool_search: bool,
    /// Days to keep the call log; 0 turns call logging off.
    pub call_log_days: u32,
    /// How long an agent's call waits for a person's approval.
    pub approval_timeout_secs: u32,
    /// `/mcp` needs an access key (or the admin token) even on loopback.
    pub require_key: bool,
    /// Offer imported spec documents to agents as MCP resources.
    pub share_specs: bool,
    /// `env:`/`keyring:` reference to an Anthropic API key; turns on
    /// "Improve with Claude" in the description linter.
    pub anthropic_key_ref: Option<String>,
    /// Name MCP clients see for this server (default `mcp-forge`).
    pub server_name: Option<String>,
    /// Instructions sent to agents when they connect.
    pub instructions: Option<String>,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            read_only: false,
            include_tags: vec![],
            exclude_tags: vec![],
            include_paths: vec![],
            exclude_paths: vec![],
            strip_nulls: false,
            max_response_chars: DEFAULT_MAX_RESPONSE_CHARS,
            tool_search: false,
            call_log_days: DEFAULT_CALL_LOG_DAYS,
            approval_timeout_secs: DEFAULT_APPROVAL_TIMEOUT_SECS,
            require_key: false,
            share_specs: false,
            anthropic_key_ref: None,
            server_name: None,
            instructions: None,
        }
    }
}

fn trimmed(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

/// Why a tool is hidden from agents, if it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Hidden {
    Disabled,
    ReadOnly,
    Tag,
    Path,
}

impl ProjectSettings {
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errs = ValidationErrors::default();
        if let Some(r) = self
            .anthropic_key_ref
            .as_deref()
            .filter(|r| !r.trim().is_empty())
        {
            if crate::SecretRef::parse(r).is_err() {
                errs.push(
                    "anthropic_key_ref",
                    "must be a reference like env:ANTHROPIC_API_KEY or keyring:NAME, not the key itself",
                );
            }
        }
        if !(MIN_MAX_RESPONSE_CHARS..=MAX_MAX_RESPONSE_CHARS).contains(&self.max_response_chars) {
            errs.push(
                "max_response_chars",
                format!("must be between {MIN_MAX_RESPONSE_CHARS} and {MAX_MAX_RESPONSE_CHARS}"),
            );
        }
        if self.call_log_days > MAX_CALL_LOG_DAYS {
            errs.push(
                "call_log_days",
                format!("must be between 0 and {MAX_CALL_LOG_DAYS}"),
            );
        }
        if !(MIN_APPROVAL_TIMEOUT_SECS..=MAX_APPROVAL_TIMEOUT_SECS)
            .contains(&self.approval_timeout_secs)
        {
            errs.push(
                "approval_timeout_secs",
                format!(
                    "must be between {MIN_APPROVAL_TIMEOUT_SECS} and {MAX_APPROVAL_TIMEOUT_SECS}"
                ),
            );
        }
        if let Some(n) = self.branding().0 {
            let ok_chars = n
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-'));
            if n.chars().count() > MAX_SERVER_NAME_CHARS || !ok_chars {
                errs.push(
                    "server_name",
                    format!(
                        "at most {MAX_SERVER_NAME_CHARS} characters: letters, digits, spaces, _ . -"
                    ),
                );
            }
        }
        if self
            .branding()
            .1
            .is_some_and(|i| i.chars().count() > MAX_INSTRUCTIONS_CHARS)
        {
            errs.push(
                "instructions",
                format!("at most {MAX_INSTRUCTIONS_CHARS} characters"),
            );
        }
        for (field, list) in [
            ("include_tags", &self.include_tags),
            ("exclude_tags", &self.exclude_tags),
            ("include_paths", &self.include_paths),
            ("exclude_paths", &self.exclude_paths),
        ] {
            if list.len() > 100 {
                errs.push(field, "at most 100 entries");
            }
            for (i, v) in list.iter().enumerate() {
                if v.trim().is_empty() || v.len() > 256 {
                    errs.push(format!("{field}[{i}]"), "must be 1–256 characters");
                }
            }
        }
        errs.into_result()
    }

    /// The server name and agent instructions, trimmed; `None` when unset or blank.
    pub fn branding(&self) -> (Option<&str>, Option<&str>) {
        (trimmed(&self.server_name), trimmed(&self.instructions))
    }

    /// `None` if agents can see the tool, else the first reason it's hidden.
    pub fn hidden_reason(&self, tool: &ToolDef) -> Option<Hidden> {
        if !tool.enabled {
            return Some(Hidden::Disabled);
        }
        let http = match &tool.kind {
            ToolKind::Http(h) => Some(h),
            // Database writes need the connection; forge-mcp hides those.
            ToolKind::Sql(_) | ToolKind::Nosql(_) | ToolKind::Chain(_) => None,
            ToolKind::Graphql(g) => {
                if self.read_only && g.operation == crate::GraphqlOperation::Mutation {
                    return Some(Hidden::ReadOnly);
                }
                None
            }
        };
        if self.read_only
            && http.is_some_and(|h| {
                !matches!(
                    h.method,
                    HttpMethod::Get | HttpMethod::Head | HttpMethod::Options
                )
            })
        {
            return Some(Hidden::ReadOnly);
        }
        let has_tag = |list: &[String]| {
            tool.tags
                .iter()
                .any(|t| list.iter().any(|l| l.eq_ignore_ascii_case(t)))
        };
        if (!self.include_tags.is_empty() && !has_tag(&self.include_tags))
            || has_tag(&self.exclude_tags)
        {
            return Some(Hidden::Tag);
        }
        // Path filters only concern HTTP tools.
        if let Some(h) = http {
            let matches = |list: &[String]| list.iter().any(|g| path_matches(g, &h.path_template));
            if (!self.include_paths.is_empty() && !matches(&self.include_paths))
                || matches(&self.exclude_paths)
            {
                return Some(Hidden::Path);
            }
        }
        None
    }

    pub fn exposes(&self, tool: &ToolDef) -> bool {
        self.hidden_reason(tool).is_none()
    }
}

/// Path filter, same rules as the UI's import filter: with `*`, `**` or `?`
/// it's a whole-path glob (`*`/`?` within one segment, `**` across);
/// without wildcards it's a case-insensitive substring match.
pub fn path_matches(pattern: &str, path: &str) -> bool {
    let p = pattern.trim();
    if p.is_empty() {
        return true;
    }
    if !p.contains(['*', '?']) {
        return path.to_lowercase().contains(&p.to_lowercase());
    }
    let pat: Vec<char> = p.to_lowercase().chars().collect();
    let s: Vec<char> = path.to_lowercase().chars().collect();
    glob(&pat, &s)
}

fn glob(p: &[char], s: &[char]) -> bool {
    match p.first() {
        None => s.is_empty(),
        Some('*') if p.get(1) == Some(&'*') => (0..=s.len()).any(|i| glob(&p[2..], &s[i..])),
        Some('*') => {
            let seg_end = s.iter().position(|c| *c == '/').unwrap_or(s.len());
            (0..=seg_end).any(|i| glob(&p[1..], &s[i..]))
        }
        Some('?') => s.first().is_some_and(|c| *c != '/') && glob(&p[1..], &s[1..]),
        Some(c) => s.first() == Some(c) && glob(&p[1..], &s[1..]),
    }
}

#[cfg(test)]
#[path = "../tests/unit/settings.rs"]
mod tests;
