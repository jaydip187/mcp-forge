//! Daily log files, next to what the terminal shows.
//!
//! `mcp-forge-YYYY-MM-DD.log` (UTC). Logging never fails or stops the
//! server: a line that can't be written is only on the terminal.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use tracing_subscriber::fmt::format::{DefaultFields, Writer};
use tracing_subscriber::fmt::{FormatFields, MakeWriter};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::EnvFilter;

/// One day's file stops here.
pub const MAX_DAY_BYTES: u64 = 100 * 1024 * 1024;

/// How long to wait before trying a file again that couldn't be written.
const RETRY_AFTER: Duration = Duration::from_secs(60);

const FULL: &str =
    "This day's log file reached its size limit; later lines are only on the terminal.\n";

type Clock = Box<dyn Fn() -> NaiveDate + Send + Sync>;

/// The log folder. Clones write to the same file.
#[derive(Clone)]
pub struct LogFiles(Arc<Shared>);

struct Shared {
    dir: PathBuf,
    keep_days: u32,
    max_bytes: u64,
    clock: Clock,
    today: Mutex<Today>,
}

struct Today {
    day: NaiveDate,
    /// `None` after a failure, until the next try.
    file: Option<File>,
    size: u64,
    failed: Option<Instant>,
}

impl LogFiles {
    /// Opens today's file in `dir` (made if missing) and deletes files older
    /// than `keep_days`.
    pub fn open(dir: &Path, keep_days: u32, max_bytes: u64) -> io::Result<Self> {
        let clock = Box::new(|| chrono::Utc::now().date_naive());
        Self::with_clock(dir, keep_days, max_bytes, clock)
    }

    fn with_clock(dir: &Path, keep_days: u32, max_bytes: u64, clock: Clock) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let day = clock();
        let (file, size) = open_day(dir, day)?;
        prune(dir, day, keep_days);
        Ok(Self(Arc::new(Shared {
            dir: dir.to_owned(),
            keep_days,
            max_bytes,
            clock,
            today: Mutex::new(Today {
                day,
                file: Some(file),
                size,
                failed: None,
            }),
        })))
    }

    /// Writes one whole line (the formatter hands lines over complete, so
    /// two processes can share the file).
    fn line(&self, text: &[u8]) {
        let s = &*self.0;
        // A thread that panicked while logging must not silence the rest.
        let mut t = s.today.lock().unwrap_or_else(|e| e.into_inner());
        let day = (s.clock)();
        let new_day = day != t.day;
        let retry = t.failed.is_some_and(|at| at.elapsed() >= RETRY_AFTER);
        if new_day || retry {
            match open_day(&s.dir, day) {
                Ok((file, size)) => {
                    (t.file, t.size, t.failed) = (Some(file), size, None);
                }
                Err(e) => t.fail(&e),
            }
            if new_day {
                t.day = day;
                prune(&s.dir, day, s.keep_days);
            }
        }
        if t.size > s.max_bytes {
            return; // Full, and the file says so.
        }
        let len = text.len() as u64;
        let full = t.size + len > s.max_bytes;
        let out = if full { FULL.as_bytes() } else { text };
        let Some(file) = t.file.as_mut() else { return };
        match file.write_all(out) {
            // Past the limit from here on, also for a server started later.
            Ok(()) if full => t.size = s.max_bytes + 1,
            Ok(()) => t.size += len,
            Err(e) => t.fail(&e),
        }
    }
}

impl Today {
    /// Says so once per outage, on the terminal: the log itself is what broke.
    fn fail(&mut self, e: &io::Error) {
        if self.failed.is_none() {
            let _ = writeln!(
                io::stderr(),
                "Can't write the log file ({e}); logging only to the terminal for now."
            );
        }
        self.file = None;
        self.failed = Some(Instant::now());
    }
}

fn open_day(dir: &Path, day: NaiveDate) -> io::Result<(File, u64)> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(dir.join(format!("mcp-forge-{}.log", day.format("%Y-%m-%d"))))?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

/// The day of a file this module wrote; `None` for any other name.
fn day_of(name: &str) -> Option<NaiveDate> {
    let date = name.strip_prefix("mcp-forge-")?.strip_suffix(".log")?;
    let day = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    // Exactly as written: parsing alone also takes `2025-1-1`.
    (day.format("%Y-%m-%d").to_string() == date).then_some(day)
}

fn prune(dir: &Path, today: NaiveDate, keep_days: u32) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .file_name()
            .to_str()
            .and_then(day_of)
            .is_some_and(|d| (today - d).num_days() > i64::from(keep_days));
        if old && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Writes to the files; never reports a failure to the caller.
pub struct LineWriter(LogFiles);

impl Write for LineWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.line(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogFiles {
    type Writer = LineWriter;

    fn make_writer(&'a self) -> LineWriter {
        LineWriter(self.clone())
    }
}

/// Its own type, so a span's fields are formatted again for the file and
/// not taken over from the terminal with its colour codes.
struct PlainFields(DefaultFields);

impl<'w> FormatFields<'w> for PlainFields {
    fn format_fields<R: tracing_subscriber::field::RecordFields>(
        &self,
        writer: Writer<'w>,
        fields: R,
    ) -> std::fmt::Result {
        self.0.format_fields(writer, fields)
    }
}

/// The log output that writes to `files`.
pub fn layer<S>(files: LogFiles) -> impl tracing_subscriber::Layer<S>
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    tracing_subscriber::fmt::layer()
        .fmt_fields(PlainFields(DefaultFields::new()))
        .with_ansi(false)
        .with_writer(files)
}

/// What is logged, from `RUST_LOG`; `info` without one that makes sense.
///
/// The MCP library's lines below `error` hold session ids and messages as
/// clients sent them, so they are left out unless `RUST_LOG` names `rmcp`.
/// So are Postgres notices, whose text comes from a customer's database.
/// Crashes are always logged: nothing else says that one happened.
pub fn filter(rust_log: Option<&str>) -> EnvFilter {
    let wanted = rust_log
        .filter(|w| !w.trim().is_empty() && EnvFilter::try_new(w).is_ok())
        .unwrap_or("info");
    let mut all = wanted.to_owned();
    for (name, ours) in [
        ("rmcp", "rmcp=error"),
        ("sqlx", "sqlx::postgres::notice=off"),
        ("forge_mcp::fault", "forge_mcp::fault=error"),
    ] {
        if !wanted.contains(name) {
            all = format!("{all},{ours}");
        }
    }
    EnvFilter::new(all)
}

#[cfg(test)]
#[path = "../tests/unit/log_files.rs"]
mod tests;
