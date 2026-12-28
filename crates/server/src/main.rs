use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use forge_exec_http::egress::EgressPolicy;
use forge_exec_http::DefaultSecretResolver;
use forge_store::Store;
use mcp_forge::config::{
    Cli, Command, ExportArgs, ImportArgs, OnConflict, OperatorAction, OperatorArgs, ServeArgs,
    StdioArgs, UserAction, UserArgs,
};
use mcp_forge::log_files::{self, LogFiles};
use mcp_forge::{supervise, AppState};
use tokio::net::TcpListener;

/// Stack for the thread that drives the server and for the runtime's workers.
/// Windows gives the main thread only 1 MiB, which debug builds outgrow.
const STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name("mcp-forge".into())
        .stack_size(STACK_BYTES)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(STACK_BYTES)
                .build()
                .context("starting the async runtime")?
                .block_on(run())
        })
        .context("starting the main thread")?
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

async fn run() -> anyhow::Result<()> {
    let command = Cli::parse().command;
    // Only the server writes files; the other commands talk to a terminal
    // or an MCP client.
    init_tracing(match &command {
        Command::Serve(args) => open_log_files(args),
        _ => None,
    });
    forge_mcp::fault::install_hook(env!("CARGO_PKG_VERSION"));
    match command {
        Command::Serve(args) => {
            let r = if args.restart_on_crash && !supervise::is_child() {
                supervise::run().await
            } else {
                serve(args).await
            };
            // Also in the log file: the terminal may be gone when someone looks.
            if let Err(e) = &r {
                tracing::error!(error = %format!("{e:#}"), "mcp-forge stopped");
            }
            match r? {
                0 => Ok(()),
                code => std::process::exit(code),
            }
        }
        Command::Stdio(args) => stdio(args).await,
        Command::Export(args) => export(args).await,
        Command::Import(args) => import(args).await,
        Command::User(args) => user(args).await,
        Command::Operator(args) => operator(args).await,
        Command::Migrate(args) => {
            forge_store::Store::migrate_pg(&args.database_url)
                .await
                .context("migrating the hosted database")?;
            tracing::info!("hosted schema is up to date");
            Ok(())
        }
    }
}

/// Trace export, when `OTEL_EXPORTER_OTLP_ENDPOINT` is set (hosted mode).
static TELEMETRY: std::sync::OnceLock<mcp_forge::hosted::telemetry::Telemetry> =
    std::sync::OnceLock::new();

/// The log files for `serve`; `None` when they are off or can't be written,
/// which doesn't keep the server from starting.
fn open_log_files(args: &ServeArgs) -> Option<LogFiles> {
    let opened = args.log_folder().and_then(|dir| {
        dir.map(|dir| {
            LogFiles::open(&dir, args.log_keep_days, log_files::MAX_DAY_BYTES)
                .with_context(|| format!("opening the log folder {}", dir.display()))
        })
        .transpose()
    });
    opened.unwrap_or_else(|e| {
        eprintln!("Not writing log files: {e:#}. Logging only to the terminal.");
        None
    })
}

/// Logs always go to stderr so stdout stays clean for the MCP stdio
/// transport, and to `files` as well.
fn init_tracing(files: Option<LogFiles>) {
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;
    let fmt = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        // Colour only on a terminal; files and `docker logs` get plain text.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()));
    let registry = tracing_subscriber::registry()
        .with(log_files::filter(std::env::var("RUST_LOG").ok().as_deref()))
        .with(fmt)
        .with(files.map(log_files::layer));
    if let Some(base) = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        match mcp_forge::hosted::telemetry::otlp(&base) {
            Ok((telemetry, layer)) => {
                registry.with(layer).init();
                let _ = TELEMETRY.set(telemetry);
                let endpoint = mcp_forge::hosted::telemetry::shown_endpoint(&base);
                tracing::info!(%endpoint, "exporting traces over OTLP");
            }
            Err(e) => {
                registry.init();
                tracing::error!(error = %format!("{e:#}"), "trace export is off");
            }
        }
        return;
    }
    registry.init();
}

/// Serves until asked to stop; the exit code to end with.
async fn serve(mut args: ServeArgs) -> anyhow::Result<i32> {
    let data_dir = args.common.resolve_data_dir()?;
    let file = mcp_forge::hosted::state_file::load(&data_dir)?;
    let mode = mcp_forge::config::select_mode(args.mode, &args.hosted, file.as_ref());
    if mode == mcp_forge::config::Mode::Hosted {
        if let Some(f) = &file {
            mcp_forge::hosted::state_file::apply(&mut args.hosted, f);
            tracing::info!(file = %data_dir.join(mcp_forge::hosted::state_file::FILE_NAME).display(), "hosted settings from the upgrade");
        }
        return serve_hosted(args).await;
    }
    let security = args.security()?;
    let store = Store::open(&data_dir)
        .await
        .with_context(|| format!("opening store in {}", data_dir.display()))?;
    let listener = TcpListener::bind(args.bind)
        .await
        .with_context(|| format!("binding {}", args.bind))?;
    let addr = listener.local_addr()?;
    tracing::info!(%addr, data_dir = %data_dir.display(), "mcp-forge listening");
    supervise::tell_listening();
    if addr.ip().is_loopback() {
        tracing::info!("open http://{addr}/ in your browser");
    }
    if security.admin_token.is_some() {
        tracing::info!("admin token required on /mcp (and accepted on /api)");
    }
    let egress = EgressPolicy {
        block_private: args.block_private_egress,
    };
    if egress.block_private {
        tracing::info!("private-network egress blocked");
    }
    let state = AppState::new(store, Arc::new(DefaultSecretResolver))
        .with_egress(egress)
        .with_security(security)
        .with_port(addr.port())
        .with_data_dir(data_dir)
        .with_client_docs(args.client_docs());
    let restarter = mcp_forge::upgrade::api::ProcessRestarter::default();
    let state = state.with_restarter(Arc::new(restarter.clone()));
    // Logs the one-time setup code when there is no account yet.
    state.login.setup_code(&state.store).await?;
    let restart = restarter.requested.clone();
    mcp_forge::serve(listener, state, async move {
        tokio::select! {
            () = shutdown_signal() => {}
            () = restart.cancelled() => {}
        }
    })
    .await?;
    if restarter.requested.is_cancelled() {
        if supervise::is_child() {
            // The parent starts it again and keeps watching.
            return Ok(supervise::RESTART_CODE);
        }
        // The upgrade wrote hosted.json: the same command now starts hosted.
        let exe = std::env::current_exe().context("finding this program to restart it")?;
        std::process::Command::new(exe)
            .args(std::env::args_os().skip(1))
            .spawn()
            .context("restarting mcp-forge")?;
        tracing::info!("restarted in hosted mode");
        return Ok(0);
    }
    tracing::info!("shut down");
    Ok(0)
}

async fn serve_hosted(args: ServeArgs) -> anyhow::Result<i32> {
    let mut state = mcp_forge::hosted::startup::prepare(&args.hosted).await?;
    state.client_docs = args.client_docs().map(Arc::new);
    let home = mcp_forge::hosted::home::ensure_home(&mut state).await?;
    tracing::info!(tenant = %home, "My projects");
    let listener = TcpListener::bind(args.bind)
        .await
        .with_context(|| format!("binding {}", args.bind))?;
    tracing::info!(
        addr = %listener.local_addr()?,
        base_domain = %state.cfg.base_domain,
        "mcp-forge (hosted) listening"
    );
    supervise::tell_listening();
    mcp_forge::hosted::serve(listener, state, shutdown_signal()).await?;
    if let Some(t) = TELEMETRY.get() {
        t.flush();
    }
    tracing::info!("shut down");
    Ok(0)
}

async fn stdio(args: StdioArgs) -> anyhow::Result<()> {
    let data_dir = args.common.resolve_data_dir()?;
    let store = Store::open(&data_dir)
        .await
        .with_context(|| format!("opening store in {}", data_dir.display()))?;
    let exec =
        forge_mcp::Executors::new(Arc::new(DefaultSecretResolver)).with_egress(EgressPolicy {
            block_private: args.block_private_egress,
        });
    forge_mcp::serve_stdio(store, exec, &args.project, STDIO_POLL).await?;
    Ok(())
}

async fn open_store(common: &mcp_forge::config::CommonArgs) -> anyhow::Result<Store> {
    let data_dir = common.resolve_data_dir()?;
    Store::open(&data_dir)
        .await
        .with_context(|| format!("opening store in {}", data_dir.display()))
}

async fn export(args: ExportArgs) -> anyhow::Result<()> {
    let store = open_store(&args.common).await?.local();
    let project = store
        .get_project_by_slug(&args.project)
        .await
        .with_context(|| format!("project `{}`", args.project))?;
    let yaml = mcp_forge::bundle::export_project(&store, project.id).await?;
    match args.out {
        Some(path) => {
            std::fs::write(&path, yaml).with_context(|| format!("writing {}", path.display()))?;
            eprintln!("Exported `{}` to {}", project.slug, path.display());
        }
        None => print!("{yaml}"),
    }
    Ok(())
}

async fn import(args: ImportArgs) -> anyhow::Result<()> {
    use std::io::Read;
    let text = match args.file.as_deref() {
        None => {
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .context("reading stdin")?;
            s
        }
        Some(p) if p.as_os_str() == "-" => {
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .context("reading stdin")?;
            s
        }
        Some(p) => {
            std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?
        }
    };
    let bundle = mcp_forge::bundle::parse_bundle(&text).map_err(|e| anyhow::anyhow!("{e}"))?;
    let store = open_store(&args.common).await?.local();
    let project = match store.get_project_by_slug(&args.project).await {
        Ok(p) => p,
        Err(forge_store::StoreError::NotFound(_)) => {
            let name = bundle
                .project
                .as_ref()
                .map_or_else(|| args.project.clone(), |p| p.name.clone());
            let p = store
                .create_project(&forge_core::ProjectInput {
                    name,
                    slug: Some(args.project.clone()),
                })
                .await?;
            eprintln!("Created project `{}`", p.slug);
            p
        }
        Err(e) => return Err(e.into()),
    };
    let policy = match args.on_conflict {
        OnConflict::Fail => forge_store::ConflictPolicy::Fail,
        OnConflict::Skip => forge_store::ConflictPolicy::Skip,
        OnConflict::Replace => forge_store::ConflictPolicy::Replace,
    };
    mcp_forge::bundle::check_full_access(&bundle, args.confirm_full_access)
        .map_err(|e| anyhow::anyhow!("{e} (pass --confirm-full-access to allow it)"))?;
    mcp_forge::bundle::check_sql_tools(&store, project.id, &bundle).await?;
    let r = store
        .import_bundle_parts(project.id, &bundle.parts(), policy, false)
        .await?;
    eprintln!(
        "Imported into `{}`: tools {} created, {} updated, {} skipped; auth configs {} created, {} updated, {} kept; connections {} created, {} updated, {} kept; resources {} created, {} updated, {} kept; prompts {} created, {} updated, {} kept",
        project.slug,
        r.tools_created.len(),
        r.tools_updated.len(),
        r.tools_skipped.len(),
        r.auth_created.len(),
        r.auth_updated.len(),
        r.auth_kept.len(),
        r.connections_created.len(),
        r.connections_updated.len(),
        r.connections_kept.len(),
        r.resources_created.len(),
        r.resources_updated.len(),
        r.resources_kept.len(),
        r.prompts_created.len(),
        r.prompts_updated.len(),
        r.prompts_kept.len()
    );
    Ok(())
}

async fn user(args: UserArgs) -> anyhow::Result<()> {
    use mcp_forge::login::{check_username, hash_password};
    let store = open_store(&args.common).await?;
    match args.action {
        UserAction::Add {
            username,
            password_stdin,
            role,
        } => {
            check_username(&username).map_err(|m| anyhow::anyhow!("username {m}"))?;
            let role = if role == "member" {
                forge_store::Role::Member
            } else {
                forge_store::Role::Admin
            };
            let password = read_new_password(password_stdin)?;
            let user = store
                .create_user_as(&username, &hash_password(&password), role)
                .await?;
            eprintln!("Created {} account `{}`", role.as_str(), user.username);
        }
        UserAction::Passwd {
            username,
            password_stdin,
        } => {
            let (user, _) = store
                .find_user_credentials(&username)
                .await?
                .with_context(|| format!("no account named `{username}`"))?;
            let password = read_new_password(password_stdin)?;
            store
                .set_password(user.id, &hash_password(&password), None)
                .await?;
            // Also lifts a sign-in lockout for the account.
            store
                .delete_backoff(&mcp_forge::login::user_key(&user.username))
                .await?;
            eprintln!(
                "Password changed for `{}`; all its sessions ended",
                user.username
            );
        }
        UserAction::List => {
            for u in store.list_users().await? {
                println!(
                    "{}\t{}\tcreated {}",
                    u.username,
                    u.role.as_str(),
                    u.created_at.format("%Y-%m-%d %H:%M UTC")
                );
            }
        }
        UserAction::Remove { username } => {
            store
                .delete_user(&username)
                .await
                .with_context(|| format!("removing `{username}`"))?;
            eprintln!("Removed account `{username}`");
        }
    }
    Ok(())
}

async fn operator(args: OperatorArgs) -> anyhow::Result<()> {
    use forge_store::{OperatorAccount, OPERATOR_SCOPES};
    use mcp_forge::login::{check_username, hash_password};

    let username = match &args.action {
        OperatorAction::Add { username, .. }
        | OperatorAction::Passwd { username, .. }
        | OperatorAction::Disable { username } => username,
    };
    check_username(username).map_err(|m| anyhow::anyhow!("username {m}"))?;

    let file = mcp_forge::hosted::state_file::load(&args.common.resolve_data_dir()?)?;
    let app = args
        .database_url
        .as_deref()
        .or_else(|| file.as_ref().map(|f| f.database_url.as_str()))
        .context("set MCP_FORGE_DATABASE_URL or supply a data directory with hosted.json")?;
    let operator = args
        .operator_database_url
        .as_deref()
        .or_else(|| file.as_ref().map(|f| f.operator_database_url.as_str()))
        .context(
            "set MCP_FORGE_OPERATOR_DATABASE_URL or supply a data directory with hosted.json",
        )?;
    let store = Store::open_pg(app, operator).await?;
    mcp_forge::hosted::startup::check(&store).await?;
    let store = store.operator();
    match args.action {
        OperatorAction::Add {
            username,
            admin,
            scope,
            password_stdin,
        } => {
            let scopes = if admin {
                OPERATOR_SCOPES.iter().map(|s| (*s).to_owned()).collect()
            } else {
                scope
            };
            OperatorAccount::validate_scopes(&scopes)?;
            let password = read_new_password(password_stdin)?;
            store
                .create_operator(&username, &hash_password(&password), &scopes)
                .await?;
            eprintln!("Created dashboard operator `{username}`");
        }
        OperatorAction::Passwd {
            username,
            password_stdin,
        } => {
            let password = read_new_password(password_stdin)?;
            store
                .reset_operator(&username, &hash_password(&password))
                .await?;
            eprintln!("Password changed for operator `{username}`. All sessions ended.");
        }
        OperatorAction::Disable { username } => {
            store.disable_operator(&username).await?;
            eprintln!("Disabled operator `{username}`. All sessions ended.");
        }
    }
    Ok(())
}

/// Prompts twice without echo, or reads one line from stdin.
fn read_new_password(from_stdin: bool) -> anyhow::Result<String> {
    let password = if from_stdin {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .context("reading stdin")?;
        // Windows PowerShell pipes text to native programs with a BOM.
        line.trim_start_matches('\u{feff}')
            .trim_end_matches(['\r', '\n'])
            .to_owned()
    } else {
        let first = rpassword::prompt_password("Password: ").context("reading password")?;
        let again = rpassword::prompt_password("Repeat password: ").context("reading password")?;
        anyhow::ensure!(first == again, "the passwords don't match");
        first
    };
    mcp_forge::login::check_password(&password).map_err(|m| anyhow::anyhow!("password {m}"))?;
    Ok(password)
}

/// How often stdio mode checks the store for tool edits made by other processes.
const STDIO_POLL: Duration = Duration::from_secs(2);

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %e, "failed to listen for ctrl-c");
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        () = ctrl_c => {}
        () = supervise::stop_asked() => {}
    }
}
