//! Response shaping: what an agent sees of a successful upstream response.
//!
//! JSON bodies can have nulls stripped and be transformed by a jq expression
//! (via jaq). Any body is then capped at a size limit with a notice saying
//! how much was cut.
//!
//! jq runs on a small pool of worker threads, never on the caller's thread:
//! an expression gets [`SHAPE_TIMEOUT`] to finish and at most
//! [`MAX_SHAPE_OUTPUTS`] results. jaq can't be interrupted, so a runaway
//! expression keeps its thread busy after the caller has given up. To keep
//! one bad shape from taking shaping down for everyone:
//! - a job whose caller already gave up is skipped, not run;
//! - a worker that times out is replaced by a fresh one, up to
//!   [`MAX_STUCK`] stuck threads (so runaways burn at most that many extra
//!   cores); past that, the pool shrinks until stuck threads finish;
//! - an expression that timed out fails at once for [`QUARANTINE`], so an
//!   agent retrying it doesn't tie up more threads.
//!
//! Once all workers are busy and the queue is full, shaping fails fast.
//! Timeouts and overload withhold the body (see [`Shaped::withheld`]).
//! Known limitation: an expression that recurses without bound
//! (`def f: 1 + f; f`) overflows the worker's stack, which aborts the
//! process. Only people who can edit tools can set expressions.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use jaq_core::load::{Arena, File, Loader};
use jaq_core::{data, unwrap_valr, Compiler, Ctx, Vars};
use jaq_json::Val;
use serde_json::Value;

/// More outputs than this from one expression is treated as a runaway filter.
pub const MAX_SHAPE_OUTPUTS: usize = 10_000;
/// How long one expression may run.
pub const SHAPE_TIMEOUT: Duration = Duration::from_millis(1_000);
const SHAPE_WORKERS: usize = 4;
const SHAPE_QUEUE: usize = 16;
const SHAPE_STACK: usize = 64 * 1024 * 1024;
/// Most threads left running runaway expressions before the pool stops
/// replacing them.
pub const MAX_STUCK: usize = 4;
/// How long an expression that timed out fails at once.
pub const QUARANTINE: Duration = Duration::from_secs(300);
const MAX_QUARANTINED: usize = 256;

// A job's phase, shared by its caller and the worker that runs it:
// QUEUED → RUNNING → DONE, or QUEUED → ABANDONED (caller gave up before a
// worker took it), or RUNNING → REPLACED (caller gave up and started a
// replacement worker; this thread exits when the job ends).
const QUEUED: u8 = 0;
const RUNNING: u8 = 1;
const ABANDONED: u8 = 2;
const REPLACED: u8 = 3;
const DONE: u8 = 4;

struct JobState {
    phase: AtomicU8,
}

struct Job {
    expr: String,
    input: Value,
    reply: SyncSender<Result<Value, String>>,
    state: Arc<JobState>,
}

struct Pool {
    tx: SyncSender<Job>,
    rx: Arc<Mutex<Receiver<Job>>>,
    stuck: AtomicUsize,
    next_id: AtomicUsize,
}

/// The shared jq workers, started on first use.
fn pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Job>(SHAPE_QUEUE);
        let pool = Pool {
            tx,
            rx: Arc::new(Mutex::new(rx)),
            stuck: AtomicUsize::new(0),
            next_id: AtomicUsize::new(0),
        };
        for _ in 0..SHAPE_WORKERS {
            spawn_worker(&pool.rx, &pool.next_id);
        }
        pool
    })
}

fn spawn_worker(rx: &Arc<Mutex<Receiver<Job>>>, next_id: &AtomicUsize) {
    let rx = rx.clone();
    let id = next_id.fetch_add(1, Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name(format!("jq-{id}"))
        .stack_size(SHAPE_STACK)
        .spawn(move || loop {
            let job = rx
                .lock()
                .map_err(|_| ())
                .and_then(|r| r.recv().map_err(|_| ()));
            let Ok(job) = job else { break };
            // Skip jobs whose caller already gave up.
            if job
                .state
                .phase
                .compare_exchange(QUEUED, RUNNING, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(&job.expr, &job.input)
            }))
            .unwrap_or_else(|_| Err("the response shape failed to run".into()));
            // The caller may have timed out and gone; that's fine.
            let _ = job.reply.send(result);
            if job.state.phase.swap(DONE, Ordering::AcqRel) == REPLACED {
                // A replacement took this thread's place while it was stuck.
                pool().stuck.fetch_sub(1, Ordering::AcqRel);
                break;
            }
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "couldn't start a jq worker thread");
    }
}

/// Expressions that timed out recently, with when they did.
fn quarantine() -> &'static Mutex<HashMap<String, Instant>> {
    static Q: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    Q.get_or_init(Mutex::default)
}

fn timeout_message() -> String {
    format!(
        "the response shape took longer than {} ms and was stopped",
        SHAPE_TIMEOUT.as_millis()
    )
}

fn quarantined(expr: &str) -> bool {
    let mut q = quarantine().lock().expect("quarantine poisoned");
    match q.get(expr) {
        Some(at) if at.elapsed() < QUARANTINE => true,
        Some(_) => {
            q.remove(expr);
            false
        }
        None => false,
    }
}

fn quarantine_add(expr: &str) {
    let mut q = quarantine().lock().expect("quarantine poisoned");
    if q.len() >= MAX_QUARANTINED {
        q.retain(|_, at| at.elapsed() < QUARANTINE);
    }
    if q.len() < MAX_QUARANTINED {
        q.insert(expr.to_owned(), Instant::now());
    }
}

/// Why `apply` failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapeError {
    pub message: String,
    /// Timed out or overloaded (not a problem with this response): the body
    /// should be withheld rather than shown unshaped.
    pub overloaded: bool,
}

/// Per-project shaping settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapeOptions {
    pub strip_nulls: bool,
    /// Maximum characters returned to the agent.
    pub max_chars: usize,
}

/// What shaping did to a body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shaped {
    /// Text for the agent (with a truncation notice when cut).
    pub text: String,
    /// True if stripping or a jq expression changed the body.
    pub transformed: bool,
    pub truncated: bool,
    /// The expression couldn't run; the unshaped body is used instead.
    pub shape_error: Option<String>,
    /// Shaping timed out or was overloaded, so the body was withheld rather
    /// than shown unshaped (the call should be reported as an error).
    pub withheld: bool,
}

/// Checks that `expr` parses and compiles. Returns a readable error.
pub fn check(expr: &str) -> Result<(), String> {
    compile(expr).map(|_| ())
}

fn compile(expr: &str) -> Result<jaq_core::Filter<data::JustLut<Val>>, String> {
    let defs = jaq_core::defs()
        .chain(jaq_std::defs())
        .chain(jaq_json::defs());
    let funs = jaq_core::funs()
        .chain(jaq_std::funs())
        .chain(jaq_json::funs());
    let loader = Loader::new(defs);
    let arena = Arena::default();
    let modules = loader
        .load(
            &arena,
            File {
                code: expr,
                path: (),
            },
        )
        .map_err(|errs| format!("can't parse the expression ({})", describe(&errs)))?;
    Compiler::default()
        .with_funs(funs)
        .compile(modules)
        .map_err(|errs| format!("can't compile the expression ({})", describe(&errs)))
}

/// jaq's error types are rich but not `Display`; their Debug form is short
/// enough once whitespace is squeezed.
fn describe(errs: &impl std::fmt::Debug) -> String {
    let s = format!("{errs:?}");
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.chars().take(300).collect()
}

/// Runs `expr` on `input`: no output → `null`, one → that value, many → array.
/// Runs on the jq workers with a time limit (see the module docs).
pub fn apply(expr: &str, input: &Value) -> Result<Value, String> {
    apply_checked(expr, input).map_err(|e| e.message)
}

/// [`apply`], telling expression errors apart from timeouts and overload.
pub fn apply_checked(expr: &str, input: &Value) -> Result<Value, ShapeError> {
    let overloaded = |message: String| ShapeError {
        message,
        overloaded: true,
    };
    if quarantined(expr) {
        return Err(overloaded(timeout_message()));
    }
    let pool = pool();
    let (reply, answer) = mpsc::sync_channel(1);
    let state = Arc::new(JobState {
        phase: AtomicU8::new(QUEUED),
    });
    let job = Job {
        expr: expr.to_owned(),
        input: input.clone(),
        reply,
        state: state.clone(),
    };
    match pool.tx.try_send(job) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => {
            return Err(overloaded("response shaping is busy; try again".into()))
        }
        Err(TrySendError::Disconnected(_)) => {
            return Err(overloaded("response shaping is unavailable".into()))
        }
    }
    match answer.recv_timeout(SHAPE_TIMEOUT) {
        Ok(r) => r.map_err(|message| ShapeError {
            message,
            overloaded: false,
        }),
        Err(RecvTimeoutError::Timeout) => {
            let never_started = state
                .phase
                .compare_exchange(QUEUED, ABANDONED, Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
            if never_started {
                // Waited in the queue the whole time: the pool is overloaded,
                // the expression isn't necessarily at fault.
                return Err(overloaded("response shaping is busy; try again".into()));
            }
            // Running past the limit: the thread is stuck on it.
            quarantine_add(expr);
            let room = pool.stuck.fetch_add(1, Ordering::AcqRel) < MAX_STUCK;
            // Only if the job is still running; if it just finished, its
            // worker is free again and needs no replacement.
            if room
                && state
                    .phase
                    .compare_exchange(RUNNING, REPLACED, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                spawn_worker(&pool.rx, &pool.next_id);
            } else {
                pool.stuck.fetch_sub(1, Ordering::AcqRel);
            }
            Err(overloaded(timeout_message()))
        }
        Err(RecvTimeoutError::Disconnected) => {
            Err(overloaded("the response shape failed to run".into()))
        }
    }
}

fn run(expr: &str, input: &Value) -> Result<Value, String> {
    let filter = compile(expr)?;
    let text = serde_json::to_string(input).expect("JSON serializes");
    let val =
        jaq_json::read::parse_single(text.as_bytes()).map_err(|e| format!("bad input: {e:?}"))?;
    let ctx = Ctx::<data::JustLut<Val>>::new(&filter.lut, Vars::new([]));
    let mut outputs = Vec::new();
    for out in filter.id.run((ctx, val)).map(unwrap_valr) {
        let v = out.map_err(|e| format!("{e}"))?;
        if outputs.len() >= MAX_SHAPE_OUTPUTS {
            return Err(format!(
                "the response shape produced more than {MAX_SHAPE_OUTPUTS} results"
            ));
        }
        let rendered = v.to_string();
        outputs.push(serde_json::from_str(&rendered).unwrap_or(Value::String(rendered)));
    }
    Ok(match outputs.len() {
        0 => Value::Null,
        1 => outputs.pop().expect("one output"),
        _ => Value::Array(outputs),
    })
}

/// Removes `null` members from objects, recursively. Array items stay put so
/// positions keep their meaning.
pub fn strip_nulls(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|_, x| !x.is_null());
            m.values_mut().for_each(strip_nulls);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_nulls),
        _ => {}
    }
}

/// Shapes a successful response body for the agent.
pub fn shape_body(
    body: &str,
    content_type: Option<&str>,
    expr: Option<&str>,
    opts: &ShapeOptions,
) -> Shaped {
    let wants_json = opts.strip_nulls || expr.is_some();
    let looks_json = content_type.is_some_and(|c| c.contains("json"))
        || body.trim_start().starts_with(['{', '[']);
    let parsed: Option<Value> = (wants_json && looks_json)
        .then(|| serde_json::from_str(body).ok())
        .flatten();

    let mut shape_error = None;
    let mut withheld = false;
    let (text, transformed) = match parsed {
        Some(mut v) => {
            if opts.strip_nulls {
                strip_nulls(&mut v);
            }
            if let Some(e) = expr {
                match apply_checked(e, &v) {
                    Ok(out) => v = out,
                    Err(err) => {
                        withheld = err.overloaded;
                        shape_error = Some(err.message);
                    }
                }
            }
            (serde_json::to_string(&v).expect("JSON serializes"), true)
        }
        None => {
            if expr.is_some() {
                shape_error = Some("the response isn't JSON".into());
            }
            (body.to_owned(), false)
        }
    };
    if withheld {
        // Fail closed: the shape may exist to hide parts of the response.
        let err = shape_error.as_deref().unwrap_or_default();
        return Shaped {
            text: format!(
                "[response_shape failed: {err}. The response was withheld; try again later or ask an admin to fix the shape.]"
            ),
            transformed: false,
            truncated: false,
            shape_error,
            withheld: true,
        };
    }
    let (text, truncated) = truncate(&text, opts.max_chars);
    let mut text = text;
    if let Some(err) = &shape_error {
        text =
            format!("[response_shape not applied: {err}. Showing the unshaped response.]\n{text}");
    }
    Shaped {
        text,
        transformed: transformed && shape_error.is_none(),
        truncated,
        shape_error,
        withheld: false,
    }
}

/// Cuts `text` to `max` characters and appends a notice saying what was cut.
pub fn truncate(text: &str, max: usize) -> (String, bool) {
    let total = text.chars().count();
    if total <= max {
        return (text.to_owned(), false);
    }
    let kept: String = text.chars().take(max).collect();
    (
        format!(
            "{kept}\n\n[Response truncated: showing the first {max} of {total} characters. \
             Ask for less data (filters, paging) or set a response_shape to keep only what's needed.]"
        ),
        true,
    )
}

#[cfg(test)]
#[path = "../tests/unit/shape.rs"]
mod tests;
