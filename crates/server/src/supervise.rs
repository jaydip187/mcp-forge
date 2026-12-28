//! `serve --restart-on-crash`: a small parent process that starts the server
//! as its child and starts it again after a crash.
//!
//! The two talk over the child's standard streams: the child says when it is
//! listening, and the parent asks it to stop. If the parent goes away the
//! child keeps serving.

use std::future::Future;
use std::io::Write as _;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, Command};

/// Set for the child, which then serves whatever its options say.
const CHILD_VAR: &str = "MCP_FORGE_SUPERVISED";
/// What the child prints once it is listening.
const LISTENING: &str = "mcp-forge: listening";
/// What the child reads when it should stop.
const STOP: &str = "stop";
/// The child's exit code when it wants to be started again (after an
/// upgrade to hosted mode).
pub const RESTART_CODE: i32 = 75;

/// Waits before the first, second, third and every later restart.
const WAITS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
];
const MAX_CRASHES: usize = 5;
const CRASH_WINDOW: Duration = Duration::from_secs(600);

/// How the server ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    Normal,
    /// It asked to be started again.
    Restart,
    Crash,
}

impl Exit {
    /// `None` when a signal ended it.
    fn of(code: Option<i32>) -> Self {
        match code {
            Some(0) => Self::Normal,
            Some(RESTART_CODE) => Self::Restart,
            _ => Self::Crash,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    Normal,
    /// Usually a wrong setting: trying again wouldn't help.
    NeverStarted,
    TooManyCrashes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Restart(Duration),
    Stop(Reason),
}

/// Recent crashes, as times since the parent started.
#[derive(Default)]
struct History {
    crashes: Vec<Duration>,
    /// Whether any child got as far as listening.
    has_listened: bool,
}

impl History {
    fn next_step(&mut self, exit: Exit, was_listening: bool, now: Duration) -> Step {
        self.has_listened |= was_listening;
        match exit {
            Exit::Normal => return Step::Stop(Reason::Normal),
            Exit::Restart => return Step::Restart(Duration::ZERO),
            Exit::Crash if !self.has_listened => return Step::Stop(Reason::NeverStarted),
            Exit::Crash => {}
        }
        self.crashes
            .retain(|at| now.saturating_sub(*at) < CRASH_WINDOW);
        self.crashes.push(now);
        if self.crashes.len() >= MAX_CRASHES {
            return Step::Stop(Reason::TooManyCrashes);
        }
        Step::Restart(WAITS[(self.crashes.len() - 1).min(WAITS.len() - 1)])
    }
}

/// Whether this process is the server a parent watches.
pub fn is_child() -> bool {
    std::env::var_os(CHILD_VAR).is_some()
}

/// Tells the parent, if there is one, that the server is listening.
pub fn tell_listening() {
    if is_child() {
        // The parent may be gone; the server carries on without it.
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{LISTENING}").and_then(|()| out.flush());
    }
}

/// Resolves when the parent asks the server to stop; never without a parent,
/// and not when the parent merely went away.
pub async fn stop_asked() {
    if is_child() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        // A plain thread: a waiting read on the runtime would hold up its end.
        std::thread::spawn(move || {
            let asked = std::io::stdin()
                .lines()
                .map_while(Result::ok)
                .any(|line| line.trim() == STOP);
            if asked {
                let _ = tx.send(());
            }
        });
        if rx.await.is_ok() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

/// Runs this program with the same options as a watched child until it stops
/// for good, and returns the exit code to end with.
pub async fn run() -> anyhow::Result<i32> {
    let exe = std::env::current_exe().context("finding this program to start the server")?;
    let started = Instant::now();
    let mut history = History::default();
    let mut stop = std::pin::pin!(stop_signal());
    loop {
        let mut child = Command::new(&exe)
            .args(std::env::args_os().skip(1))
            .env(CHILD_VAR, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("starting the server")?;
        let listening = Arc::new(AtomicBool::new(false));
        let reader = watch_output(&mut child, listening.clone());
        let pid = child.id();
        tracing::info!(pid, "watching the server");
        let (status, stopping) = wait_or_stop(&mut child, &mut stop).await;
        let status = status.context("waiting for the server")?;
        let code = status.code();
        // The reader ends with the child's output.
        let _ = tokio::time::timeout(Duration::from_secs(1), reader).await;
        let was_listening = listening.load(Ordering::SeqCst);
        if stopping {
            tracing::info!(%status, "stopped with the server");
            return Ok(0);
        }
        match history.next_step(Exit::of(code), was_listening, started.elapsed()) {
            Step::Restart(wait) if wait.is_zero() => tracing::info!("starting the server again"),
            Step::Restart(wait) => {
                tracing::error!(pid, %status, wait_secs = wait.as_secs(), "the server crashed; starting it again");
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = &mut stop => return Ok(0),
                }
            }
            Step::Stop(Reason::Normal) => return Ok(0),
            Step::Stop(Reason::NeverStarted) => {
                tracing::error!(%status, "the server didn't start; not trying again (check its settings)");
                return Ok(failed(code));
            }
            Step::Stop(Reason::TooManyCrashes) => {
                tracing::error!(%status, crashes = MAX_CRASHES, "the server keeps crashing; giving up");
                return Ok(failed(code));
            }
        }
    }
}

/// The child's exit code, or 1 if it can't be passed on.
fn failed(code: Option<i32>) -> i32 {
    code.filter(|c| (1..=255).contains(c)).unwrap_or(1)
}

/// Passes the child's output on and notes when it says it is listening.
fn watch_output(child: &mut Child, listening: Arc<AtomicBool>) -> tokio::task::JoinHandle<()> {
    let out = child.stdout.take();
    tokio::spawn(async move {
        let Some(out) = out else { return };
        let mut lines = BufReader::new(out).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line == LISTENING {
                listening.store(true, Ordering::SeqCst);
            } else {
                let _ = writeln!(std::io::stdout(), "{line}");
            }
        }
    })
}

/// Waits until the child ends, or `stop` resolves and it was asked to end;
/// `true` for the second.
async fn wait_or_stop(
    child: &mut Child,
    stop: impl Future<Output = ()>,
) -> (std::io::Result<ExitStatus>, bool) {
    // Taken out first: waiting closes the input it finds on the child.
    let input = child.stdin.take();
    tokio::select! {
        status = child.wait() => (status, false),
        () = stop => (stop_child(child, input).await, true),
    }
}

/// Asks the child to stop and waits for it; a second signal ends it at once.
async fn stop_child(child: &mut Child, input: Option<ChildStdin>) -> std::io::Result<ExitStatus> {
    if let Some(mut stdin) = input {
        // It may be gone already, or stopping by the same Ctrl+C.
        let _ = stdin.write_all(format!("{STOP}\n").as_bytes()).await;
        let _ = stdin.flush().await;
    }
    tokio::select! {
        status = child.wait() => return status,
        () = stop_signal() => {}
    }
    child.kill().await?;
    child.wait().await
}

/// Ctrl+C, or a service manager's request to stop.
async fn stop_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %e, "failed to listen for ctrl-c");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                () = ctrl_c => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    ctrl_c.await;
}

#[cfg(test)]
#[path = "../tests/unit/supervise.rs"]
mod tests;
