//! Structured local JSONL logging to stderr. Never logs pixels, audio, or
//! typed text content (only action names, counts, routes and timings).

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

static LOGS_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(enabled: bool) {
    LOGS_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn log_event(event: &str, fields: Value) {
    if !LOGS_ENABLED.load(Ordering::SeqCst) {
        return;
    }
    let mut obj = match fields {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    obj.insert("event".into(), Value::String(event.to_string()));
    obj.insert(
        "ts_ms".into(),
        json!(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)),
    );
    eprintln!("{}", Value::Object(obj));
}
