use super::*;
use serde_json::json;

/// Runaway expressions tie up workers for a second; tests that use them
/// run alone so other shaping tests don't see a busy pool.
static POOL_GUARD: std::sync::RwLock<()> = std::sync::RwLock::new(());

fn runaway() -> std::sync::RwLockWriteGuard<'static, ()> {
    POOL_GUARD.write().unwrap_or_else(|e| e.into_inner())
}

fn shaping() -> std::sync::RwLockReadGuard<'static, ()> {
    POOL_GUARD.read().unwrap_or_else(|e| e.into_inner())
}

const OPTS: ShapeOptions = ShapeOptions {
    strip_nulls: false,
    max_chars: 1_000,
};

#[test]
fn jq_expressions() {
    let _pool = shaping();
    let users = json!([
        { "id": 1, "name": "Ada", "email": "ada@x.io", "meta": { "plan": "pro" } },
        { "id": 2, "name": "Linus", "email": null, "meta": { "plan": "free" } }
    ]);
    assert_eq!(
        apply("map({id, name})", &users).unwrap(),
        json!([{ "id": 1, "name": "Ada" }, { "id": 2, "name": "Linus" }])
    );
    assert_eq!(apply(".[0].meta.plan", &users).unwrap(), json!("pro"));
    assert_eq!(
        apply(".[] | .name", &users).unwrap(),
        json!(["Ada", "Linus"]),
        "many outputs → array"
    );
    assert_eq!(
        apply("empty", &users).unwrap(),
        Value::Null,
        "no output → null"
    );
    assert_eq!(apply("length", &users).unwrap(), json!(2));
    assert_eq!(
        apply("[.[] | select(.meta.plan == \"pro\") | .email]", &users).unwrap(),
        json!(["ada@x.io"])
    );
    assert_eq!(apply("map(.id) | add", &users).unwrap(), json!(3));
}

#[test]
fn bad_expressions_are_reported() {
    let _pool = shaping();
    assert!(check("map({id, name})").is_ok());
    let e = check(".foo | ").unwrap_err();
    assert!(e.contains("can't parse"), "{e}");
    let e = check("no_such_function(1)").unwrap_err();
    assert!(e.contains("can't compile"), "{e}");
    let e = apply("error(\"boom\")", &json!({ "a": 1 })).unwrap_err();
    assert!(e.contains("boom"), "{e}");
    let e = apply("repeat(1)", &json!(null)).unwrap_err();
    assert!(e.contains("more than"), "{e}");
}

#[test]
fn strip_nulls_recursively() {
    let _pool = shaping();
    let mut v = json!({ "a": null, "b": { "c": null, "d": 1 }, "e": [null, { "f": null }] });
    strip_nulls(&mut v);
    assert_eq!(v, json!({ "b": { "d": 1 }, "e": [null, {}] }));
}

#[test]
fn truncation_notice() {
    let _pool = shaping();
    let (t, cut) = truncate("héllo wörld", 5);
    assert!(cut);
    assert!(
        t.starts_with("héllo\n\n[Response truncated: showing the first 5 of 11 characters."),
        "{t}"
    );
    let (t, cut) = truncate("short", 5);
    assert_eq!((t.as_str(), cut), ("short", false));
}

#[test]
fn shape_body_pipeline() {
    let _pool = shaping();
    let body = r#"{"items":[{"id":1,"note":null},{"id":2,"note":"x"}],"next":null}"#;
    let s = shape_body(
        body,
        Some("application/json"),
        Some(".items | map(.id)"),
        &OPTS,
    );
    assert_eq!(s.text, "[1,2]");
    assert!(s.transformed && !s.truncated && s.shape_error.is_none());

    let strip = ShapeOptions {
        strip_nulls: true,
        max_chars: 1_000,
    };
    let s = shape_body(body, Some("application/json"), None, &strip);
    assert_eq!(s.text, r#"{"items":[{"id":1},{"id":2,"note":"x"}]}"#);

    // No shaping configured: the body passes through untouched.
    let s = shape_body(body, Some("application/json"), None, &OPTS);
    assert_eq!((s.text.as_str(), s.transformed), (body, false));

    // A failing expression falls back to the raw body with a note.
    let s = shape_body(
        body,
        Some("application/json"),
        Some("error(\"no such field\")"),
        &OPTS,
    );
    assert!(s.shape_error.is_some());
    assert!(
        s.text.starts_with("[response_shape not applied:"),
        "{}",
        s.text
    );
    assert!(s.text.ends_with(body));

    // Non-JSON with an expression: note, then the text.
    let s = shape_body("plain text", Some("text/plain"), Some("."), &OPTS);
    assert_eq!(s.shape_error.as_deref(), Some("the response isn't JSON"));

    // Size cap applies after shaping.
    let tiny = ShapeOptions {
        strip_nulls: false,
        max_chars: 10,
    };
    let s = shape_body(body, Some("application/json"), None, &tiny);
    assert!(s.truncated && s.text.starts_with(r#"{"items":["#));
}

#[test]
fn runaway_filter_times_out() {
    let _pool = runaway();
    let t = std::time::Instant::now();
    let e = apply("last(range(1e12))", &json!(null)).unwrap_err();
    assert!(e.contains("took longer than"), "{e}");
    assert!(t.elapsed() < std::time::Duration::from_secs(3));
}

#[test]
fn endless_outputs_are_capped() {
    let _pool = runaway();
    let e = apply("repeat(1)", &json!(null)).unwrap_err();
    assert!(e.contains("more than 10000 results"), "{e}");
}

#[test]
fn shaping_still_works_after_a_timeout() {
    let _pool = runaway();
    let _ = apply("last(range(1e12))", &json!(null));
    assert_eq!(apply(".a", &json!({ "a": 2 })).unwrap(), json!(2));
}

#[test]
fn compile_errors_are_unchanged() {
    let _pool = shaping();
    let e = apply(".a |", &json!(null)).unwrap_err();
    assert!(e.starts_with("can't parse the expression"), "{e}");
}

#[test]
fn repeated_runaway_does_not_stall_shaping() {
    let _pool = runaway();
    // An agent retrying a tool with a runaway shape: the first call times
    // out, the rest fail fast without taking more workers.
    for _ in 0..5 {
        let t = std::time::Instant::now();
        let e = apply("last(range(1e13))", &json!(null)).unwrap_err();
        assert!(e.contains("took longer than"), "{e}");
        assert!(t.elapsed() < std::time::Duration::from_secs(3));
    }
    assert_eq!(apply(".a", &json!({ "a": 2 })).unwrap(), json!(2));
}

#[test]
fn distinct_runaways_leave_capacity() {
    let _pool = runaway();
    // Stuck workers are replaced (up to a cap), so a few different runaway
    // shapes don't take shaping down for everyone.
    for e in ["last(range(1e14))", "last(range(1e15))"] {
        assert!(apply(e, &json!(null)).is_err());
    }
    for _ in 0..8 {
        assert_eq!(apply(".a", &json!({ "a": 2 })).unwrap(), json!(2));
    }
}

#[test]
fn overload_withholds_the_body() {
    let _pool = runaway();
    let s = shape_body(
        r#"{"secret":"s3","public":1}"#,
        Some("application/json"),
        Some("last(range(1e12))"),
        &OPTS,
    );
    assert!(s.withheld, "{s:?}");
    assert!(!s.text.contains("s3"), "{}", s.text);
    assert!(s.text.contains("took longer than"), "{}", s.text);
    // A plain expression error still falls back to the unshaped body.
    let s = shape_body(
        r#"{"a":1}"#,
        Some("application/json"),
        Some(".a | error(\"x\")"),
        &OPTS,
    );
    assert!(!s.withheld);
    assert!(s.text.contains("\"a\":1"), "{}", s.text);
}
