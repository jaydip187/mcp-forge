//! Response shaping: what an agent sees of a successful upstream response.
//!
//! JSON bodies can have nulls stripped and be transformed by a jq expression
//! (via jaq). Any body is then capped at a size limit with a notice saying
//! how much was cut.
//!
//! jq runs on a small pool of worker threads, never on the caller's thread:
//! an expression gets [`SHAPE_TIMEOUT`] to finish and at most
//! [`MAX_SHAPE_OUTPUTS`] results. jaq can't be interrupted, so a runaway
//! expression keeps its worker busy after the caller has given up; with
//! [`SHAPE_WORKERS`] workers, runaways can tie up at most that many cores,
//! and once all are busy and the queue is full, shaping fails fast instead
//! of piling up. Known limitation: an expression that recurses without
//! bound (`def f: 1 + f; f`) overflows the worker's stack, which aborts the
//! process. Only people who can edit tools can set expressions.

use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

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

type Job = (String, Value, SyncSender<Result<Value, String>>);

/// The shared jq workers, started on first use.
fn workers() -> &'static SyncSender<Job> {
    static POOL: OnceLock<SyncSender<Job>> = OnceLock::new();
    POOL.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Job>(SHAPE_QUEUE);
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..SHAPE_WORKERS {
            let rx = rx.clone();
            std::thread::Builder::new()
                .name(format!("jq-{i}"))
                .stack_size(SHAPE_STACK)
                .spawn(move || loop {
                    let job = rx
                        .lock()
                        .map_err(|_| ())
                        .and_then(|r| r.recv().map_err(|_| ()));
                    let Ok((expr, input, reply)) = job else { break };
                    // The caller may have timed out and gone; that's fine.
                    let _ = reply.send(run(&expr, &input));
                })
                .expect("spawning a jq worker thread");
        }
        tx
    })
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
    let (reply, answer) = mpsc::sync_channel(1);
    match workers().try_send((expr.to_owned(), input.clone(), reply)) {
        Ok(()) => {}
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
            return Err("response shaping is busy; try again".into())
        }
    }
    match answer.recv_timeout(SHAPE_TIMEOUT) {
        Ok(r) => r,
        Err(RecvTimeoutError::Timeout) => Err(format!(
            "the response shape took longer than {} ms and was stopped",
            SHAPE_TIMEOUT.as_millis()
        )),
        Err(RecvTimeoutError::Disconnected) => Err("the response shape failed to run".into()),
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
    let (text, transformed) = match parsed {
        Some(mut v) => {
            if opts.strip_nulls {
                strip_nulls(&mut v);
            }
            if let Some(e) = expr {
                match apply(e, &v) {
                    Ok(out) => v = out,
                    Err(err) => shape_error = Some(err),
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
