use std::sync::atomic::{AtomicI64, Ordering};

use tracing_subscriber::layer::SubscriberExt as _;

use super::*;

/// 1 December 2026 plus the days in `offset`.
fn clock(offset: &Arc<AtomicI64>) -> Clock {
    let offset = offset.clone();
    Box::new(move || day(1) + chrono::Duration::days(offset.load(Ordering::SeqCst)))
}

fn day(d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
}

fn open(dir: &Path, max: u64, offset: &Arc<AtomicI64>) -> LogFiles {
    LogFiles::with_clock(dir, 14, max, clock(offset)).unwrap()
}

fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap_or_default()
}

#[test]
fn new_day_new_file() {
    let (tmp, offset) = (tempfile::tempdir().unwrap(), Arc::default());
    let logs = open(tmp.path(), 1000, &offset);
    logs.line(b"one\n");
    offset.store(1, Ordering::SeqCst);
    logs.line(b"two\n");
    logs.line(b"three\n");
    assert_eq!(read(tmp.path(), "mcp-forge-2026-12-01.log"), "one\n");
    assert_eq!(read(tmp.path(), "mcp-forge-2026-12-02.log"), "two\nthree\n");
}

#[test]
fn old_files_go_and_others_stay() {
    let (tmp, offset) = (tempfile::tempdir().unwrap(), Arc::default());
    let stay = [
        "mcp-forge-2026-11-17.log",
        "mcp-forge-2026-11-30.log",
        "mcp-forge-2025-01-01.log.txt",
        "mcp-forge-2025-1-1.log",
        "mcp-forge-2025-13-01.log",
        "server.log",
        "my-mcp-forge-2025-01-01.log",
    ];
    let go = ["mcp-forge-2026-11-16.log", "mcp-forge-2025-01-01.log"];
    for f in stay.iter().chain(&go) {
        std::fs::write(tmp.path().join(f), "x").unwrap();
    }
    std::fs::create_dir(tmp.path().join("mcp-forge-2024-01-01.log")).unwrap();
    let logs = open(tmp.path(), 1000, &offset);
    for f in stay {
        assert!(tmp.path().join(f).exists(), "{f} was deleted");
    }
    for f in go {
        assert!(!tmp.path().join(f).exists(), "{f} is still there");
    }
    // And again when the day changes, not only at the start.
    offset.store(1, Ordering::SeqCst);
    logs.line(b"x\n");
    assert!(!tmp.path().join("mcp-forge-2026-11-17.log").exists());
    assert!(tmp.path().join("mcp-forge-2024-01-01.log").exists());
}

#[test]
fn stops_at_the_size_limit() {
    let (tmp, offset) = (tempfile::tempdir().unwrap(), Arc::default());
    let logs = open(tmp.path(), 10, &offset);
    for _ in 0..5 {
        logs.line(b"1234\n");
    }
    let text = read(tmp.path(), "mcp-forge-2026-12-01.log");
    assert_eq!(text.matches("1234\n").count(), 2, "{text}");
    assert!(
        text.ends_with("later lines are only on the terminal.\n"),
        "{text}"
    );
    assert_eq!(text.lines().count(), 3, "{text}");
    // A restart on the same day doesn't start over or say it again.
    let logs = open(tmp.path(), 10, &offset);
    logs.line(b"1234\n");
    assert_eq!(read(tmp.path(), "mcp-forge-2026-12-01.log"), text);
    // The next day has room.
    offset.store(1, Ordering::SeqCst);
    logs.line(b"1234\n");
    assert_eq!(read(tmp.path(), "mcp-forge-2026-12-02.log"), "1234\n");
}

#[test]
fn restart_appends() {
    let (tmp, offset) = (tempfile::tempdir().unwrap(), Arc::default());
    open(tmp.path(), 1000, &offset).line(b"before\n");
    open(tmp.path(), 1000, &offset).line(b"after\n");
    assert_eq!(
        read(tmp.path(), "mcp-forge-2026-12-01.log"),
        "before\nafter\n"
    );
}

#[test]
fn an_unwritable_folder_is_an_error_at_the_start() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("logs");
    std::fs::write(&file, "in the way").unwrap();
    assert!(LogFiles::open(&file, 14, 1000).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "in the way");
}

#[test]
fn a_file_that_cannot_be_opened_later_never_fails_the_caller() {
    let (tmp, offset) = (tempfile::tempdir().unwrap(), Arc::default());
    let logs = open(tmp.path(), 1000, &offset);
    // The next day's name is taken by a folder.
    std::fs::create_dir(tmp.path().join("mcp-forge-2026-12-02.log")).unwrap();
    offset.store(1, Ordering::SeqCst);
    let mut w = logs.make_writer();
    assert_eq!(w.write(b"lost\n").unwrap(), 5);
    offset.store(2, Ordering::SeqCst);
    logs.line(b"back\n");
    assert_eq!(read(tmp.path(), "mcp-forge-2026-12-03.log"), "back\n");
}

/// The terminal's colours must not reach the file, spans included.
#[test]
fn the_file_has_no_colour_codes() {
    let (tmp, offset) = (tempfile::tempdir().unwrap(), Arc::default());
    let logs = open(tmp.path(), 10_000, &offset);
    let terminal = tracing_subscriber::fmt::layer()
        .with_writer(std::io::sink)
        .with_ansi(true);
    let both = tracing_subscriber::registry()
        .with(terminal)
        .with(layer(logs));
    tracing::subscriber::with_default(both, || {
        let span = tracing::info_span!("request", reference = "A7F3K2QX");
        let _in = span.enter();
        tracing::error!(tool = "ping", "it broke");
    });
    let text = read(tmp.path(), "mcp-forge-2026-12-01.log");
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(text.contains("reference=\"A7F3K2QX\""), "{text}");
    assert!(text.contains("it broke"), "{text}");
}

/// Its lower levels hold session ids and what clients sent.
#[test]
fn the_mcp_library_logs_only_errors_unless_asked() {
    let logged = |rust_log: Option<&str>| {
        let (tmp, offset) = (tempfile::tempdir().unwrap(), Arc::default());
        let logs = open(tmp.path(), 10_000, &offset);
        let all = tracing_subscriber::registry()
            .with(filter(rust_log))
            .with(layer(logs));
        tracing::subscriber::with_default(all, || {
            tracing::info!(target: "rmcp::transport", "library-info");
            tracing::warn!(target: "rmcp::service", "library-warning");
            tracing::error!(target: "rmcp::service", "library-error");
            tracing::info!(target: "mcp_forge", "our-info");
        });
        read(tmp.path(), "mcp-forge-2026-12-01.log")
    };
    for rust_log in [
        None,
        Some("info"),
        Some("info,mcp_forge=debug"),
        Some("not==valid"),
    ] {
        let text = logged(rust_log);
        assert!(!text.contains("library-info"), "{rust_log:?}: {text}");
        assert!(!text.contains("library-warning"), "{rust_log:?}: {text}");
        assert!(text.contains("library-error"), "{rust_log:?}: {text}");
        assert!(text.contains("our-info"), "{rust_log:?}: {text}");
    }
    assert!(logged(Some("info,rmcp=info")).contains("library-info"));
}

/// A crash always leaves a trace; what a database's own code says never does.
#[test]
fn crashes_are_logged_and_database_notices_are_not() {
    for rust_log in [
        None,
        Some("mcp_forge=debug"),
        Some("off"),
        Some("rmcp=info"),
    ] {
        let (tmp, offset) = (tempfile::tempdir().unwrap(), Arc::default());
        let logs = open(tmp.path(), 10_000, &offset);
        let all = tracing_subscriber::registry()
            .with(filter(rust_log))
            .with(layer(logs));
        tracing::subscriber::with_default(all, || {
            tracing::error!(target: "forge_mcp::fault", "crashed");
            tracing::warn!(target: "sqlx::postgres::notice", "a-notice");
            tracing::error!(target: "mcp_forge", "ours");
        });
        let text = read(tmp.path(), "mcp-forge-2026-12-01.log");
        assert!(text.contains("crashed"), "{rust_log:?}: {text}");
        assert!(!text.contains("a-notice"), "{rust_log:?}: {text}");
    }
}
