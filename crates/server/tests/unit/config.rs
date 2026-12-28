use super::*;

fn parse(args: &[&str]) -> Cli {
    Cli::try_parse_from(args).unwrap()
}

#[test]
fn serve_defaults() {
    let Command::Serve(s) = parse(&["mcp-forge", "serve"]).command else {
        panic!("expected serve");
    };
    assert_eq!(s.bind, DEFAULT_BIND.parse().unwrap());
}

#[test]
fn serve_flags() {
    let Command::Serve(s) = parse(&[
        "mcp-forge",
        "serve",
        "--bind",
        "0.0.0.0:9000",
        "--data-dir",
        "/tmp/x",
    ])
    .command
    else {
        panic!("expected serve");
    };
    assert_eq!(s.bind, "0.0.0.0:9000".parse().unwrap());
    assert_eq!(
        s.common.resolve_data_dir().unwrap(),
        PathBuf::from("/tmp/x")
    );
}

#[test]
fn non_loopback_requires_token() {
    let serve = |args: &[&str]| {
        let mut full = vec!["mcp-forge", "serve"];
        full.extend_from_slice(args);
        match parse(&full).command {
            Command::Serve(s) => s,
            _ => unreachable!(),
        }
    };
    let local = serve(&[]).security().unwrap();
    assert!(local.loopback_hosts_only && local.admin_token.is_none());
    assert!(serve(&["--bind", "0.0.0.0:7410"]).security().is_err());
    assert!(serve(&["--bind", "0.0.0.0:7410", "--admin-token", "short"])
        .security()
        .is_err());
    let open = serve(&[
        "--bind",
        "0.0.0.0:7410",
        "--admin-token",
        "0123456789abcdef",
    ])
    .security()
    .unwrap();
    assert!(!open.loopback_hosts_only);
    assert_eq!(open.admin_token.as_deref(), Some("0123456789abcdef"));
}

#[test]
fn export_import_args() {
    let Command::Export(e) = parse(&["mcp-forge", "export", "--project", "demo"]).command else {
        panic!("expected export");
    };
    assert_eq!((e.project.as_str(), e.out), ("demo", None));
    let Command::Import(i) = parse(&[
        "mcp-forge",
        "import",
        "--project",
        "demo",
        "tools.yaml",
        "--on-conflict",
        "replace",
    ])
    .command
    else {
        panic!("expected import");
    };
    assert_eq!(i.file, Some(PathBuf::from("tools.yaml")));
    assert_eq!(i.on_conflict, OnConflict::Replace);
    assert!(Cli::try_parse_from(["mcp-forge", "import"]).is_err());
}

#[test]
fn stdio_requires_project() {
    assert!(Cli::try_parse_from(["mcp-forge", "stdio"]).is_err());
    let Command::Stdio(s) = parse(&["mcp-forge", "stdio", "--project", "demo"]).command else {
        panic!("expected stdio");
    };
    assert_eq!(s.project, "demo");
}

#[test]
fn data_dir_defaults_under_home() {
    let args = CommonArgs { data_dir: None };
    if let Ok(dir) = args.resolve_data_dir() {
        assert!(dir.ends_with(DATA_DIR_NAME));
    }
}

#[test]
fn block_private_egress_flag() {
    let Command::Serve(s) = parse(&["mcp-forge", "serve"]).command else {
        panic!("expected serve");
    };
    assert!(!s.block_private_egress, "off by default");
    let Command::Serve(s) = parse(&["mcp-forge", "serve", "--block-private-egress"]).command else {
        panic!("expected serve");
    };
    assert!(s.block_private_egress);
    let Command::Stdio(s) = parse(&[
        "mcp-forge",
        "stdio",
        "--project",
        "p",
        "--block-private-egress",
    ])
    .command
    else {
        panic!("expected stdio");
    };
    assert!(s.block_private_egress);
}

#[test]
fn log_and_restart_options() {
    let serve = |more: &[&str]| {
        let mut args = vec!["mcp-forge", "serve", "--data-dir", "d"];
        args.extend(more);
        match parse(&args).command {
            Command::Serve(s) => s,
            _ => panic!("expected serve"),
        }
    };
    let s = serve(&[]);
    assert_eq!(
        s.log_folder().unwrap(),
        Some(std::path::Path::new("d").join("logs"))
    );
    assert_eq!(s.log_keep_days, 14);
    assert!(!s.restart_on_crash, "off by default");
    let s = serve(&["--log-dir", "elsewhere", "--log-keep-days", "3"]);
    assert_eq!(s.log_folder().unwrap(), Some("elsewhere".into()));
    assert_eq!(s.log_keep_days, 3);
    assert_eq!(serve(&["--log-files", "off"]).log_folder().unwrap(), None);
    assert!(serve(&["--restart-on-crash"]).restart_on_crash);
}

#[test]
fn client_id_documents_option() {
    for (args, on) in [
        (&["mcp-forge", "serve"][..], true),
        (
            &["mcp-forge", "serve", "--client-id-documents", "off"][..],
            false,
        ),
        (
            &["mcp-forge", "serve", "--client-id-documents", "on"][..],
            true,
        ),
    ] {
        let Command::Serve(s) = parse(args).command else {
            panic!("expected serve");
        };
        assert_eq!(s.client_docs().is_some(), on, "{args:?}");
    }
}
