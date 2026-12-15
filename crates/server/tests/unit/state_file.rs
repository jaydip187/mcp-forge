use super::*;
use crate::config::{select_mode, Mode};
use crate::hosted::HostedArgs;

fn file() -> HostedFile {
    HostedFile {
        version: 1,
        database_url: "postgres://forge_app:a@db/mcp_forge".into(),
        operator_database_url: "postgres://forge_operator:o@db/mcp_forge".into(),
        kms: "local:/data/kek.hex".into(),
        base_domain: "mcp.example.com".into(),
        public_scheme: "http".into(),
        ui: "console+portal".into(),
        default_tenant: "acme".into(),
        upgraded_at: "2026-12-15T00:00:00Z".parse().unwrap(),
        upgraded_from: "/data".into(),
    }
}

fn empty() -> HostedArgs {
    HostedArgs::default()
}

fn with_db_url() -> HostedArgs {
    HostedArgs {
        database_url: Some("postgres://env/db".into()),
        ..HostedArgs::default()
    }
}

#[test]
fn forced_self_hosted_wins() {
    assert_eq!(
        select_mode(Some(Mode::SelfHosted), &with_db_url(), Some(&file())),
        Mode::SelfHosted
    );
}

#[test]
fn forced_hosted_wins() {
    assert_eq!(
        select_mode(Some(Mode::Hosted), &empty(), None),
        Mode::Hosted
    );
}

#[test]
fn env_db_url_means_hosted() {
    assert_eq!(select_mode(None, &with_db_url(), None), Mode::Hosted);
}

#[test]
fn file_means_hosted() {
    assert_eq!(select_mode(None, &empty(), Some(&file())), Mode::Hosted);
}

#[test]
fn nothing_means_self_hosted() {
    assert_eq!(select_mode(None, &empty(), None), Mode::SelfHosted);
}

#[test]
fn file_fills_what_env_left_unset() {
    let mut a = empty();
    apply(&mut a, &file());
    assert_eq!(
        a.database_url.as_deref(),
        Some(file().database_url.as_str())
    );
    assert_eq!(a.kms.as_deref(), Some("local:/data/kek.hex"));
    assert_eq!(a.base_domain.as_deref(), Some("mcp.example.com"));
    assert_eq!(a.public_scheme, "http");
    assert_eq!(a.ui, "console+portal");
    assert_eq!(a.default_tenant.as_deref(), Some("acme"));
}

#[test]
fn env_overrides_file() {
    let mut a = HostedArgs {
        base_domain: Some("env.example".into()),
        public_scheme: "https".into(),
        ui: "none".into(),
        ..HostedArgs::default()
    };
    apply(&mut a, &file());
    assert_eq!(a.base_domain.as_deref(), Some("env.example"));
    // "https" and "portal" are clap's defaults, so the file may replace them;
    // anything else was chosen and stays.
    assert_eq!(a.public_scheme, "http");
    assert_eq!(a.ui, "none");
}

#[test]
fn save_then_load_round_trips() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(load(d.path()).unwrap(), None);
    save(d.path(), &file()).unwrap();
    assert_eq!(load(d.path()).unwrap(), Some(file()));
    assert!(!d.path().join("hosted.json.tmp").exists());
}

#[test]
fn unknown_version_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let mut v = serde_json::to_value(file()).unwrap();
    v["version"] = 2.into();
    std::fs::write(d.path().join(FILE_NAME), v.to_string()).unwrap();
    let e = load(d.path()).unwrap_err().to_string();
    assert!(e.contains("version"), "{e}");
}

#[cfg(unix)]
#[test]
fn file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let d = tempfile::tempdir().unwrap();
    save(d.path(), &file()).unwrap();
    let mode = std::fs::metadata(d.path().join(FILE_NAME))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}
