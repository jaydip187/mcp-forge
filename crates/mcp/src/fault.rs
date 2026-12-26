//! Reference numbers for internal errors, and crash capture.
//!
//! A request gets an [`ErrorRef`]; whatever fails while serving it logs that
//! reference and tells the caller the same one.

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe, PanicHookInfo};
use std::sync::Arc;

/// Letters and digits that can't be mistaken for each other.
const ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// Shows crash messages that may contain data, for debugging.
const DETAILS_VAR: &str = "MCP_FORGE_LOG_CRASH_DETAILS";

/// What a person quotes to find an error in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorRef(Arc<str>);

impl ErrorRef {
    #[allow(clippy::new_without_default)] // Every one is different.
    pub fn new() -> Self {
        // Bytes 6 and 8 of a v4 UUID hold fixed bits; the rest are random.
        let id = uuid::Uuid::new_v4().into_bytes();
        let text: String = [0, 1, 2, 3, 4, 5, 10, 11]
            .iter()
            .map(|&i: &usize| ALPHABET[usize::from(id[i] % 32)] as char)
            .collect();
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ErrorRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

tokio::task_local! {
    static CURRENT: ErrorRef;
}

/// Runs `f` with `r` as the reference of anything that fails in it. Tasks
/// that `f` spawns don't inherit it.
pub async fn with_ref<F: Future>(r: ErrorRef, f: F) -> F::Output {
    CURRENT.scope(r, f).await
}

/// The reference of the work running now, if it has one.
pub fn current_ref() -> Option<ErrorRef> {
    CURRENT.try_with(Clone::clone).ok()
}

/// What a caller is told about an error on our side.
pub fn internal_message() -> String {
    match current_ref() {
        Some(r) => format!("Something went wrong. Reference {r}."),
        None => "Something went wrong. The details are in the server log.".into(),
    }
}

/// The work panicked; the panic hook has logged it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crashed;

impl fmt::Display for Crashed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("crashed")
    }
}

impl std::error::Error for Crashed {}

/// Runs `f`, turning a panic into an error so its caller carries on.
pub async fn catch<F: Future>(f: F) -> Result<F::Output, Crashed> {
    // On the heap: the work can be a large future, and every future around
    // this one would grow by it (test threads have little stack).
    let mut f = Box::pin(f);
    std::future::poll_fn(move |cx| {
        // `f` is never polled again after a panic: this future is done then.
        match catch_unwind(AssertUnwindSafe(|| f.as_mut().poll(cx))) {
            Ok(poll) => poll.map(Ok),
            Err(_) => std::task::Poll::Ready(Err(Crashed)),
        }
    })
    .await
}

/// The part of a crash message that may be logged. A fixed message is text
/// from our code; a built one can hold a customer's value.
fn crash_message(payload: &(dyn Any + Send), details: bool) -> String {
    if let Some(fixed) = payload.downcast_ref::<&'static str>() {
        return (*fixed).to_owned();
    }
    match payload.downcast_ref::<String>() {
        Some(built) if details => built.clone(),
        _ => "message withheld".into(),
    }
}

/// Logs every crash from now on, instead of the standard message on stderr
/// (which would show the values in it).
pub fn install_hook(version: &'static str) {
    let details = std::env::var(DETAILS_VAR).is_ok_and(|v| v.trim() == "1");
    std::panic::set_hook(Box::new(move |info| log_crash(info, version, details)));
}

fn log_crash(info: &PanicHookInfo<'_>, version: &str, details: bool) {
    let place = info.location().map_or_else(
        || "unknown".to_owned(),
        |l| format!("{}:{}", l.file(), l.line()),
    );
    let reference = current_ref();
    let thread = std::thread::current();
    tracing::error!(
        version,
        reference = reference.as_ref().map_or("none", ErrorRef::as_str),
        thread = thread.name().unwrap_or("unnamed"),
        place,
        message = crash_message(info.payload(), details),
        backtrace = %std::backtrace::Backtrace::force_capture(),
        "crashed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_use_the_safe_alphabet() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..2000 {
            let r = ErrorRef::new();
            assert_eq!(r.as_str().len(), 8, "{r}");
            assert!(
                r.as_str()
                    .chars()
                    .all(|c| "23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains(c)),
                "{r}"
            );
            seen.insert(r.to_string());
        }
        assert_eq!(seen.len(), 2000);
    }

    #[tokio::test]
    async fn catch_returns_the_value_or_the_crash() {
        assert_eq!(catch(async { 7 }).await, Ok(7));
        let crashed = catch(async {
            tokio::task::yield_now().await;
            panic!("boom");
        });
        assert_eq!(crashed.await, Err::<(), _>(Crashed));
    }

    #[tokio::test]
    async fn the_message_names_the_current_reference() {
        assert_eq!(current_ref(), None);
        assert_eq!(
            internal_message(),
            "Something went wrong. The details are in the server log."
        );
        let r = ErrorRef::new();
        let (seen, text) = with_ref(r.clone(), async {
            tokio::task::yield_now().await;
            (current_ref(), internal_message())
        })
        .await;
        assert_eq!(seen, Some(r.clone()));
        assert_eq!(text, format!("Something went wrong. Reference {r}."));
    }

    /// What a crash with `f` would log as its message.
    fn logged(details: bool, f: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let payload = std::panic::catch_unwind(f).unwrap_err();
        crash_message(payload.as_ref(), details)
    }

    #[test]
    fn fixed_messages_are_kept() {
        assert_eq!(logged(false, || panic!("poisoned")), "poisoned");
    }

    #[test]
    fn built_messages_are_withheld() {
        let secret = String::from("marker-51c");
        assert_eq!(
            logged(false, move || panic!("bad value {secret}")),
            "message withheld"
        );
        let r: Result<(), String> = std::hint::black_box(Err("marker-51c".into()));
        assert_eq!(logged(false, move || r.unwrap()), "message withheld");
        assert_eq!(
            logged(false, || std::panic::panic_any(5_u8)),
            "message withheld"
        );
    }

    #[test]
    fn details_can_be_turned_on() {
        let n = std::hint::black_box(41);
        assert_eq!(
            logged(true, move || panic!("bad value {n}")),
            "bad value 41"
        );
    }
}
