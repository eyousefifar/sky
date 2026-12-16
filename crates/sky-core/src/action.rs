//! Typed desktop action schema, validation, and JSON schema used for
//! constrained decoding. Mirrors (and tightens) Opensky's `commands.js`.
//!
//! Coordinates use 0..1000 on each axis, origin top-left, relative to the
//! primary display.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Map, Value};
use std::fmt;

pub const MAX_STEPS: usize = 8;
pub const MAX_TEXT_CHARS: usize = 5000;
pub const MAX_ANSWER_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Open {
        text: String,
    },
    Move {
        x: f32,
        y: f32,
    },
    Click {
        x: Option<f32>,
        y: Option<f32>,
    },
    DoubleClick {
        x: Option<f32>,
        y: Option<f32>,
    },
    RightClick {
        x: Option<f32>,
        y: Option<f32>,
    },
    Scroll {
        dy: i64,
    },
    Press {
        text: String,
    },
    Type {
        text: String,
    },
    Label {
        text: String,
        x: f32,
        y: f32,
    },
    Box {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        text: Option<String>,
    },
    Line {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        text: Option<String>,
    },
    CopyRegion {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Record {
        seconds: i64,
    },
    Wait {
        seconds: f32,
    },
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::Open { .. } => "open",
            Action::Move { .. } => "move",
            Action::Click { .. } => "click",
            Action::DoubleClick { .. } => "double_click",
            Action::RightClick { .. } => "right_click",
            Action::Scroll { .. } => "scroll",
            Action::Press { .. } => "press",
            Action::Type { .. } => "type",
            Action::Label { .. } => "label",
            Action::Box { .. } => "box",
            Action::Line { .. } => "line",
            Action::CopyRegion { .. } => "copy_region",
            Action::Record { .. } => "record",
            Action::Wait { .. } => "wait",
        }
    }

    /// Construct a label action using the default anchor (500, 400).
    pub fn label(text: impl Into<String>) -> Self {
        Action::Label {
            text: text.into(),
            x: 500.0,
            y: 400.0,
        }
    }

    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        let mut put = |k: &str, v: Value| {
            m.insert(k.to_string(), v);
        };
        put("action", Value::String(self.name().to_string()));
        match self {
            Action::Open { text } | Action::Press { text } | Action::Type { text } => {
                put("text", Value::String(text.clone()));
            }
            Action::Move { x, y } => {
                put("x", num(*x));
                put("y", num(*y));
            }
            Action::Click { x, y } | Action::DoubleClick { x, y } | Action::RightClick { x, y } => {
                if let Some(x) = x {
                    put("x", num(*x));
                }
                if let Some(y) = y {
                    put("y", num(*y));
                }
            }
            Action::Scroll { dy } => {
                put("dy", json!(dy));
            }
            Action::Label { text, x, y } => {
                put("text", Value::String(text.clone()));
                put("x", num(*x));
                put("y", num(*y));
            }
            Action::Box { x, y, w, h, text } | Action::Line { x, y, w, h, text } => {
                put("x", num(*x));
                put("y", num(*y));
                put("w", num(*w));
                put("h", num(*h));
                if let Some(t) = text {
                    put("text", Value::String(t.clone()));
                }
            }
            Action::CopyRegion { x, y, w, h } => {
                put("x", num(*x));
                put("y", num(*y));
                put("w", num(*w));
                put("h", num(*h));
            }
            Action::Record { seconds } => {
                put("seconds", json!(seconds));
            }
            Action::Wait { seconds } => {
                put("seconds", num(*seconds));
            }
        }
        Value::Object(m)
    }

    /// Parse and validate one action from a JSON object. Unknown actions,
    /// unknown fields, missing fields or wrong types are rejected.
    pub fn from_value(value: &Value) -> Result<Action, ActionError> {
        let obj = value
            .as_object()
            .ok_or_else(|| ActionError::Malformed("action must be an object".into()))?;
        let name = obj
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| ActionError::Malformed("missing action string".into()))?;

        let allowed: &[&str] = match name {
            "open" => &["action", "text"],
            "move" => &["action", "x", "y"],
            "click" | "double_click" | "right_click" => &["action", "x", "y"],
            "scroll" => &["action", "dy"],
            "press" | "type" => &["action", "text"],
            "label" => &["action", "text", "x", "y"],
            "box" | "line" => &["action", "x", "y", "w", "h", "text"],
            "copy_region" => &["action", "x", "y", "w", "h"],
            "record" => &["action", "seconds"],
            "wait" => &["action", "seconds"],
            _ => return Err(ActionError::UnknownAction(name.to_string())),
        };
        for k in obj.keys() {
            if !allowed.contains(&k.as_str()) {
                return Err(ActionError::Malformed(format!(
                    "unexpected field '{k}' for action '{name}'"
                )));
            }
        }

        let req_text = |field: &str| -> Result<String, ActionError> {
            obj.get(field)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| ActionError::Malformed(format!("missing string '{field}'")))
        };
        let opt_text = |field: &str| -> Result<Option<String>, ActionError> {
            match obj.get(field) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.clone())),
                Some(_) => Err(ActionError::Malformed(format!(
                    "'{field}' must be a string"
                ))),
            }
        };
        let req_f32 = |field: &str| -> Result<f32, ActionError> {
            match obj.get(field) {
                Some(v) => v
                    .as_f64()
                    .map(|n| n as f32)
                    .ok_or_else(|| ActionError::Malformed(format!("'{field}' must be a number"))),
                None => Err(ActionError::Malformed(format!("missing number '{field}'"))),
            }
        };
        let opt_f32 = |field: &str| -> Result<Option<f32>, ActionError> {
            match obj.get(field) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => v
                    .as_f64()
                    .map(|n| Some(n as f32))
                    .ok_or_else(|| ActionError::Malformed(format!("'{field}' must be a number"))),
            }
        };

        let action = match name {
            "open" => Action::Open {
                text: req_text("text")?,
            },
            "move" => Action::Move {
                x: req_f32("x")?,
                y: req_f32("y")?,
            },
            "click" => Action::Click {
                x: opt_f32("x")?,
                y: opt_f32("y")?,
            },
            "double_click" => Action::DoubleClick {
                x: opt_f32("x")?,
                y: opt_f32("y")?,
            },
            "right_click" => Action::RightClick {
                x: opt_f32("x")?,
                y: opt_f32("y")?,
            },
            "scroll" => {
                let dy = obj
                    .get("dy")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| ActionError::Malformed("'dy' must be an integer".into()))?;
                Action::Scroll { dy }
            }
            "press" => Action::Press {
                text: req_text("text")?,
            },
            "type" => Action::Type {
                text: req_text("text")?,
            },
            "label" => Action::Label {
                text: req_text("text")?,
                x: opt_f32("x")?.unwrap_or(500.0),
                y: opt_f32("y")?.unwrap_or(400.0),
            },
            "box" => Action::Box {
                x: req_f32("x")?,
                y: req_f32("y")?,
                w: req_f32("w")?,
                h: req_f32("h")?,
                text: opt_text("text")?,
            },
            "line" => Action::Line {
                x: req_f32("x")?,
                y: req_f32("y")?,
                w: req_f32("w")?,
                h: req_f32("h")?,
                text: opt_text("text")?,
            },
            "copy_region" => Action::CopyRegion {
                x: req_f32("x")?,
                y: req_f32("y")?,
                w: req_f32("w")?,
                h: req_f32("h")?,
            },
            "record" => {
                let seconds = obj
                    .get("seconds")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| ActionError::Malformed("'seconds' must be an integer".into()))?;
                Action::Record { seconds }
            }
            "wait" => {
                let seconds = obj
                    .get("seconds")
                    .and_then(Value::as_f64)
                    .map(|n| n as f32)
                    .ok_or_else(|| ActionError::Malformed("'seconds' must be a number".into()))?;
                Action::Wait { seconds }
            }
            _ => unreachable!(),
        };
        validate_action(&action)?;
        Ok(action)
    }

    /// Parse a JSON array of 1..=8 actions and validate the whole batch.
    /// Also accepts a `{steps: [...]}` object with no other fields.
    pub fn parse_steps_value(value: &Value) -> Result<Vec<Action>, ActionError> {
        let arr = match value {
            Value::Array(arr) => arr,
            Value::Object(map) => {
                for key in map.keys() {
                    if key != "steps" {
                        return Err(ActionError::Malformed(format!(
                            "unexpected field '{key}' in steps object"
                        )));
                    }
                }
                map.get("steps")
                    .and_then(Value::as_array)
                    .ok_or_else(|| ActionError::Malformed("expected a steps array".into()))?
            }
            _ => return Err(ActionError::Malformed("expected a steps array".into())),
        };
        let steps = arr
            .iter()
            .map(Action::from_value)
            .collect::<Result<Vec<_>, _>>()?;
        validate_steps(&steps)?;
        Ok(steps)
    }

    /// Parse a JSON string containing either an action array or `{steps: [...]}`.
    pub fn parse_steps_str(text: &str) -> Result<Vec<Action>, ActionError> {
        let value: Value = serde_json::from_str(text)
            .map_err(|e| ActionError::Malformed(format!("invalid JSON: {e}")))?;
        Action::parse_steps_value(&value)
    }

    /// True when this action changes state and should refresh the screen.
    pub fn mutates(&self) -> bool {
        mutates(self)
    }
}

fn num(v: f32) -> Value {
    if (v.fract()).abs() < 1e-6 {
        json!(v.round() as i64)
    } else {
        serde_json::Number::from_f64(v as f64)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

impl Serialize for Action {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Action::from_value(&v).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionError {
    #[error("unsupported action: {0}")]
    UnknownAction(String),
    #[error("malformed action: {0}")]
    Malformed(String),
    #[error("expected 1-{MAX_STEPS} actions, got {0}")]
    BatchSize(usize),
    #[error("invalid position: {0}")]
    Position(String),
    #[error("invalid region: {0}")]
    Region(String),
    #[error("invalid scroll amount: {0}")]
    Scroll(i64),
    #[error("invalid text: {0}")]
    Text(String),
    #[error("unsupported app: {0}")]
    App(String),
    #[error("unsupported shortcut: {0}")]
    Shortcut(String),
    #[error("invalid duration: {0}")]
    Duration(String),
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_value())
    }
}

/// Validate one action. `Label` may already carry defaults; unknown fields and
/// out-of-range values are rejected with typed errors.
pub fn validate_action(action: &Action) -> Result<(), ActionError> {
    match action {
        Action::Open { text } => {
            check_text(text, "open")?;
            let canonical = canonical_app(text).ok_or_else(|| ActionError::App(text.clone()))?;
            if canonical.is_empty() {
                return Err(ActionError::App(text.clone()));
            }
        }
        Action::Type { text } => check_text(text, "type")?,
        Action::Press { text } => {
            check_text(text, "press")?;
            validate_chord(text)?;
        }
        Action::Label { text, x, y } => {
            check_text(text, "label")?;
            check_pos(*x, *y)?;
        }
        Action::Move { x, y } => check_pos(*x, *y)?,
        Action::Click { x, y } | Action::DoubleClick { x, y } | Action::RightClick { x, y } => {
            if x.is_some() != y.is_some() {
                return Err(ActionError::Position(
                    "click needs both x and y, or neither".into(),
                ));
            }
            if let (Some(x), Some(y)) = (x, y) {
                check_pos(*x, *y)?;
            }
        }
        Action::Box { x, y, w, h, text } | Action::Line { x, y, w, h, text } => {
            check_region(*x, *y, *w, *h)?;
            if let Some(t) = text {
                check_text(t, "label text")?;
            }
        }
        Action::CopyRegion { x, y, w, h } => check_region(*x, *y, *w, *h)?,
        Action::Scroll { dy } => {
            if !(-3000..=3000).contains(dy) {
                return Err(ActionError::Scroll(*dy));
            }
        }
        Action::Record { seconds } => {
            if !(1..=15).contains(seconds) {
                return Err(ActionError::Duration(format!("record {seconds}s")));
            }
        }
        Action::Wait { seconds } => {
            if !seconds.is_finite() || !(0.0..=10.0).contains(seconds) {
                return Err(ActionError::Duration(format!("wait {seconds}s")));
            }
        }
    }
    Ok(())
}

/// Validate a model-provided batch: 1..=8 valid actions.
pub fn validate_steps(steps: &[Action]) -> Result<(), ActionError> {
    if steps.is_empty() || steps.len() > MAX_STEPS {
        return Err(ActionError::BatchSize(steps.len()));
    }
    for step in steps {
        validate_action(step)?;
    }
    Ok(())
}

fn check_pos(x: f32, y: f32) -> Result<(), ActionError> {
    if x.is_finite() && y.is_finite() && (0.0..=1000.0).contains(&x) && (0.0..=1000.0).contains(&y)
    {
        Ok(())
    } else {
        Err(ActionError::Position(format!("({x}, {y})")))
    }
}

fn check_region(x: f32, y: f32, w: f32, h: f32) -> Result<(), ActionError> {
    check_pos(x, y)?;
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return Err(ActionError::Region(format!("{x},{y} {w}x{h}")));
    }
    if x + w > 1000.0 + 1e-3 || y + h > 1000.0 + 1e-3 {
        return Err(ActionError::Region("region exceeds 0..1000".into()));
    }
    Ok(())
}

fn check_text(text: &str, what: &str) -> Result<(), ActionError> {
    if text.is_empty() {
        return Err(ActionError::Text(format!("{what} text is empty")));
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(ActionError::Text(format!("{what} text is too long")));
    }
    Ok(())
}

const APPS: &[&str] = &[
    "desktop",
    "downloads",
    "documents",
    "pictures",
    "videos",
    "calendar",
    "mail",
    "calculator",
    "notes",
    "files",
    "browser",
    "settings",
    "music",
    "camera",
    "spotify",
    "chrome",
    "slack",
    "textedit",
    "notepad",
];

/// Resolve a user/model app name or alias to the closed allowlist name.
pub fn canonical_app(text: &str) -> Option<&'static str> {
    let name = text
        .trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let name = name.strip_suffix(".app").unwrap_or(&name);
    let mapped = match name {
        "safari" | "web browser" | "default browser" => "browser",
        "google chrome" => "chrome",
        "finder" | "file explorer" | "file manager" => "files",
        "system settings" | "system preferences" => "settings",
        "photo booth" => "camera",
        "apple music" => "music",
        "text edit" => "textedit",
        other => other,
    };
    APPS.iter().copied().find(|a| *a == mapped)
}

pub fn is_known_app(text: &str) -> bool {
    canonical_app(text).is_some()
}

pub fn app_allowlist() -> &'static [&'static str] {
    APPS
}

/// Validate a shortcut chord: `mods? + key`, at most 4 modifiers, closed key
/// set (letters, digits, punctuation `,./=[]-`, arrow/named keys, F1-F12).
pub fn validate_chord(text: &str) -> Result<(), ActionError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ActionError::Shortcut("empty".into()));
    }
    let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(ActionError::Shortcut(text.to_string()));
    }
    let (key, mods) = parts.split_last().unwrap();
    if mods.len() > 4 {
        return Err(ActionError::Shortcut(format!("too many modifiers: {text}")));
    }
    for m in mods {
        let m = m.to_ascii_lowercase();
        if !matches!(m.as_str(), "primary" | "ctrl" | "alt" | "shift" | "meta") {
            return Err(ActionError::Shortcut(format!("unknown modifier: {m}")));
        }
    }
    let key = key.to_ascii_lowercase();
    let named = matches!(
        key.as_str(),
        "space"
            | "enter"
            | "tab"
            | "escape"
            | "backspace"
            | "delete"
            | "home"
            | "end"
            | "left"
            | "right"
            | "up"
            | "down"
            | "pageup"
            | "pagedown"
    );
    let single = key.len() == 1
        && key
            .chars()
            .next()
            .map(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ",./=[]-".contains(c))
            .unwrap_or(false);
    let function = key
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .map(|n| (1..=12).contains(&n))
        .unwrap_or(false);
    if named || single || function {
        Ok(())
    } else {
        Err(ActionError::Shortcut(text.to_string()))
    }
}

/// Keys that may be pressed without approval (navigation / tab / focus keys).
pub fn is_safe_key(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    if matches!(
        t.as_str(),
        "tab"
            | "shift+tab"
            | "escape"
            | "left"
            | "right"
            | "up"
            | "down"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "ctrl+tab"
            | "ctrl+shift+tab"
    ) {
        return true;
    }
    if let Some(rest) = t.strip_prefix("primary+") {
        return matches!(
            rest,
            "l" | "f" | "t" | "a" | "=" | "-" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
        );
    }
    false
}

/// Actions proposed by a model that require local `Allow once` review.
/// Explicit built-in local fast-path commands bypass this (documented list).
pub fn needs_review(action: &Action) -> bool {
    match action {
        Action::Click { .. } | Action::DoubleClick { .. } | Action::RightClick { .. } => true,
        Action::Press { text } => !is_safe_key(text),
        Action::Record { .. } | Action::CopyRegion { .. } | Action::Type { .. } => true,
        Action::Open { .. } => true,
        _ => false,
    }
}

/// Actions that change state and should be followed by a fresh screen check.
pub fn mutates(action: &Action) -> bool {
    matches!(
        action,
        Action::Click { .. }
            | Action::DoubleClick { .. }
            | Action::RightClick { .. }
            | Action::Type { .. }
            | Action::Press { .. }
            | Action::Scroll { .. }
            | Action::Open { .. }
            | Action::Record { .. }
    )
}

fn coord_schema() -> Value {
    json!({ "type": "number", "minimum": 0, "maximum": 1000 })
}

fn text_schema() -> Value {
    json!({ "type": "string", "minLength": 1, "maxLength": MAX_TEXT_CHARS })
}

fn region_size_schema() -> Value {
    json!({ "type": "number", "exclusiveMinimum": 0, "maximum": 1000 })
}

/// One action object schema. Per-action branches keep required fields and
/// bounds aligned with `Action::from_value` / `validate_action`. Cross-field
/// rules JSON Schema cannot express (region `x+w <= 1000`, `y+h <= 1000`, open
/// app aliases, chord grammar) remain enforced by the Rust validator.
fn action_item_schema() -> Value {
    let mut variants: Vec<Value> = Vec::new();
    variants.push(json!({
        "type": "object",
        "properties": {
            "action": { "const": "open" },
            "text": { "type": "string", "enum": app_allowlist() }
        },
        "required": ["action", "text"],
        "additionalProperties": false
    }));
    variants.push(json!({
        "type": "object",
        "properties": {
            "action": { "const": "move" },
            "x": coord_schema(),
            "y": coord_schema()
        },
        "required": ["action", "x", "y"],
        "additionalProperties": false
    }));
    for name in ["click", "double_click", "right_click"] {
        variants.push(json!({
            "type": "object",
            "properties": { "action": { "const": name } },
            "required": ["action"],
            "additionalProperties": false
        }));
        variants.push(json!({
            "type": "object",
            "properties": {
                "action": { "const": name },
                "x": coord_schema(),
                "y": coord_schema()
            },
            "required": ["action", "x", "y"],
            "additionalProperties": false
        }));
    }
    variants.push(json!({
        "type": "object",
        "properties": {
            "action": { "const": "scroll" },
            "dy": { "type": "integer", "minimum": -3000, "maximum": 3000 }
        },
        "required": ["action", "dy"],
        "additionalProperties": false
    }));
    for name in ["press", "type"] {
        variants.push(json!({
            "type": "object",
            "properties": {
                "action": { "const": name },
                "text": text_schema()
            },
            "required": ["action", "text"],
            "additionalProperties": false
        }));
    }
    variants.push(json!({
        "type": "object",
        "properties": {
            "action": { "const": "label" },
            "text": text_schema(),
            "x": coord_schema(),
            "y": coord_schema()
        },
        "required": ["action", "text"],
        "additionalProperties": false
    }));
    for name in ["box", "line"] {
        variants.push(json!({
            "type": "object",
            "properties": {
                "action": { "const": name },
                "x": coord_schema(),
                "y": coord_schema(),
                "w": region_size_schema(),
                "h": region_size_schema(),
                "text": text_schema()
            },
            "required": ["action", "x", "y", "w", "h"],
            "additionalProperties": false,
            "description": "x+w <= 1000 and y+h <= 1000 are enforced by the validator."
        }));
    }
    variants.push(json!({
        "type": "object",
        "properties": {
            "action": { "const": "copy_region" },
            "x": coord_schema(),
            "y": coord_schema(),
            "w": region_size_schema(),
            "h": region_size_schema()
        },
        "required": ["action", "x", "y", "w", "h"],
        "additionalProperties": false,
        "description": "x+w <= 1000 and y+h <= 1000 are enforced by the validator."
    }));
    variants.push(json!({
        "type": "object",
        "properties": {
            "action": { "const": "record" },
            "seconds": { "type": "integer", "minimum": 1, "maximum": 15 }
        },
        "required": ["action", "seconds"],
        "additionalProperties": false
    }));
    variants.push(json!({
        "type": "object",
        "properties": {
            "action": { "const": "wait" },
            "seconds": { "type": "number", "minimum": 0, "maximum": 10 }
        },
        "required": ["action", "seconds"],
        "additionalProperties": false
    }));
    json!({ "type": "object", "oneOf": variants })
}

fn steps_array_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "maxItems": MAX_STEPS,
        "items": action_item_schema()
    })
}

/// JSON schema for constrained decoding of a model reply. Accepts the canonical
/// object shape (`answer` and/or `steps`) or a bare 1..=8 action array.
pub fn action_json_schema() -> Value {
    json!({
        "oneOf": [
            {
                "type": "object",
                "properties": {
                    "answer": { "type": "string", "maxLength": MAX_ANSWER_CHARS },
                    "steps": steps_array_schema()
                },
                "required": ["answer"],
                "additionalProperties": false
            },
            {
                "type": "object",
                "properties": { "steps": steps_array_schema() },
                "required": ["steps"],
                "additionalProperties": false
            },
            steps_array_schema()
        ]
    })
}

/// JSON schema for the single-coordinate pointing response `[x, y]`.
pub fn point_json_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 2,
        "maxItems": 2,
        "items": { "type": "number", "minimum": 0, "maximum": 1000 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn roundtrip(action: Action) {
        let value = action.to_value();
        let parsed = Action::from_value(&value).unwrap_or_else(|e| panic!("{action:?}: {e}"));
        assert_eq!(parsed, action, "round trip {value}");
        let serde_value = serde_json::to_value(&action).unwrap();
        let parsed2: Action = serde_json::from_value(serde_value).unwrap();
        assert_eq!(parsed2, action);
    }

    #[test]
    fn all_fourteen_actions_round_trip_and_validate() {
        let cases = vec![
            Action::Open {
                text: "calculator".into(),
            },
            Action::Move { x: 500.0, y: 250.0 },
            Action::Click { x: None, y: None },
            Action::Click {
                x: Some(10.0),
                y: Some(20.0),
            },
            Action::DoubleClick { x: None, y: None },
            Action::RightClick {
                x: Some(999.0),
                y: Some(1.0),
            },
            Action::Scroll { dy: -600 },
            Action::Press {
                text: "primary+t".into(),
            },
            Action::Type {
                text: "Hello, world!".into(),
            },
            Action::Label {
                text: "Hi".into(),
                x: 500.0,
                y: 400.0,
            },
            Action::Box {
                x: 10.0,
                y: 10.0,
                w: 100.0,
                h: 50.0,
                text: Some("Save".into()),
            },
            Action::Line {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0,
                text: None,
            },
            Action::CopyRegion {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0,
            },
            Action::Record { seconds: 3 },
            Action::Wait { seconds: 0.0 },
            Action::Wait { seconds: 10.0 },
        ];
        for action in cases {
            validate_action(&action).unwrap();
            roundtrip(action);
        }
        assert_eq!(
            Action::label("Hello"),
            Action::Label {
                text: "Hello".into(),
                x: 500.0,
                y: 400.0
            }
        );
        assert!(Action::Scroll { dy: 1 }.mutates());
        assert!(!Action::Label {
            text: "x".into(),
            x: 0.0,
            y: 0.0
        }
        .mutates());
        assert_eq!(Action::Scroll { dy: 1 }.name(), "scroll");
    }

    #[test]
    fn invalid_positions_and_regions_rejected() {
        for bad in [
            Action::Move { x: -1.0, y: 0.0 },
            Action::Move { x: 1001.0, y: 0.0 },
            Action::Move {
                x: f32::NAN,
                y: 0.0,
            },
            Action::Click {
                x: Some(0.0),
                y: None,
            },
            Action::Click {
                x: Some(0.0),
                y: Some(1000.1),
            },
            Action::Label {
                text: "x".into(),
                x: 500.0,
                y: -0.1,
            },
        ] {
            assert!(validate_action(&bad).is_err(), "{bad:?}");
        }
        for bad in [
            Action::Box {
                x: 900.0,
                y: 0.0,
                w: 200.0,
                h: 10.0,
                text: None,
            },
            Action::Box {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 10.0,
                text: None,
            },
            Action::Line {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: -5.0,
                text: None,
            },
            Action::CopyRegion {
                x: 0.0,
                y: 990.0,
                w: 10.0,
                h: 20.0,
            },
        ] {
            assert!(validate_action(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn scroll_record_wait_text_and_app_bounds() {
        assert!(validate_action(&Action::Scroll { dy: 3000 }).is_ok());
        assert!(validate_action(&Action::Scroll { dy: -3000 }).is_ok());
        assert!(validate_action(&Action::Scroll { dy: 3001 }).is_err());
        assert!(validate_action(&Action::Record { seconds: 1 }).is_ok());
        assert!(validate_action(&Action::Record { seconds: 15 }).is_ok());
        assert!(validate_action(&Action::Record { seconds: 0 }).is_err());
        assert!(validate_action(&Action::Record { seconds: 16 }).is_err());
        assert!(validate_action(&Action::Wait { seconds: 10.1 }).is_err());
        assert!(validate_action(&Action::Wait {
            seconds: f32::INFINITY
        })
        .is_err());
        assert!(validate_action(&Action::Type {
            text: String::new()
        })
        .is_err());
        assert!(validate_action(&Action::Type {
            text: "a".repeat(5000)
        })
        .is_ok());
        assert!(validate_action(&Action::Type {
            text: "a".repeat(5001)
        })
        .is_err());
        assert!(validate_action(&Action::Open {
            text: "calculator".into()
        })
        .is_ok());
        assert!(validate_action(&Action::Open {
            text: "terminal".into()
        })
        .is_err());
        assert!(validate_action(&Action::Open {
            text: "sh -c id".into()
        })
        .is_err());
        assert_eq!(canonical_app("Google Chrome"), Some("chrome"));
        assert_eq!(canonical_app("Safari.app"), Some("browser"));
        assert_eq!(canonical_app("System Preferences"), Some("settings"));
        assert_eq!(canonical_app("unknown"), None);
        assert!(is_known_app("downloads"));
        assert!(app_allowlist().contains(&"calculator"));
    }

    #[test]
    fn shortcut_grammar_accepts_only_valid_chords() {
        for ok in [
            "primary+t",
            "ctrl+shift+s",
            "alt+left",
            "meta+space",
            "primary+=",
            "primary+-",
            "primary+,",
            "f12",
            "escape",
            "ctrl+alt+shift+meta+1",
            "pagedown",
            "primary+.",
        ] {
            validate_chord(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
        for bad in [
            "",
            "+",
            "ctrl+",
            "hyper+a",
            "ctrl+meta+alt+shift+super+a",
            "f13",
            "ctrl+ab",
            "ctrl+!",
            "win+a",
        ] {
            assert!(validate_chord(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn review_and_safe_key_sets() {
        for safe in [
            "tab",
            "shift+tab",
            "escape",
            "left",
            "ctrl+tab",
            "primary+l",
            "primary+t",
        ] {
            assert!(crate::action::is_safe_key(safe), "{safe}");
        }
        for risky in ["ctrl+shift+s", "primary+q", "alt+f4", "enter", "ctrl+w"] {
            assert!(!crate::action::is_safe_key(risky), "{risky}");
        }
        assert!(needs_review(&Action::Click { x: None, y: None }));
        assert!(needs_review(&Action::Type { text: "x".into() }));
        assert!(needs_review(&Action::Press {
            text: "ctrl+q".into()
        }));
        assert!(!needs_review(&Action::Press { text: "tab".into() }));
        assert!(!needs_review(&Action::Scroll { dy: 600 }));
        assert!(!needs_review(&Action::Label {
            text: "x".into(),
            x: 0.0,
            y: 0.0
        }));
    }

    #[test]
    fn json_parsing_rejects_unknown_fields_actions_and_bad_types() {
        assert!(Action::from_value(&json!({"action": "explode"})).is_err());
        assert!(Action::from_value(&json!({"action": "click", "confirmed": true})).is_err());
        assert!(Action::from_value(&json!({"action": "scroll", "dy": 600.5})).is_err());
        assert!(Action::from_value(&json!({"action": "type", "text": 5})).is_err());
        assert!(
            Action::from_value(&json!({"action": "label", "text": "x", "x": 500, "y": 400}))
                .is_ok()
        );
        assert!(Action::parse_steps_str("[{\"action\":\"scroll\",\"dy\":600}]").is_ok());
        assert!(
            Action::parse_steps_str("{\"steps\":[{\"action\":\"scroll\",\"dy\":600}]}").is_ok()
        );
        assert!(Action::parse_steps_str(
            "{\"steps\":[{\"action\":\"scroll\",\"dy\":600}],\"confirmed\":true}"
        )
        .is_err());
        assert!(Action::parse_steps_str("not json").is_err());
    }

    #[test]
    fn batch_limits_enforced() {
        let one = json!({"action": "wait", "seconds": 0});
        assert!(Action::parse_steps_value(&json!([])).is_err());
        let eight = vec![one.clone(); 8];
        assert!(Action::parse_steps_value(&json!(eight)).is_ok());
        let nine = vec![one; 9];
        assert!(Action::parse_steps_value(&json!(nine)).is_err());
        // Invalid step rejects whole batch.
        let mixed = json!([
            {"action": "scroll", "dy": 100},
            {"action": "click", "x": 5000, "y": 0}
        ]);
        assert!(Action::parse_steps_value(&mixed).is_err());
        let steps = Action::parse_steps_str("[{\"action\":\"scroll\",\"dy\":100}]").unwrap();
        validate_steps(&steps).unwrap();
    }

    /// Minimal JSON schema checker for the keyword subset emitted by
    /// `action_json_schema`/`point_json_schema` (test-only; no extra deps).
    fn schema_accepts(schema: &Value, instance: &Value) -> bool {
        if let Some(branches) = schema.get("oneOf").and_then(Value::as_array) {
            if branches
                .iter()
                .filter(|branch| schema_accepts(branch, instance))
                .count()
                != 1
            {
                return false;
            }
        }
        if let Some(branches) = schema.get("anyOf").and_then(Value::as_array) {
            if !branches
                .iter()
                .any(|branch| schema_accepts(branch, instance))
            {
                return false;
            }
        }
        if let Some(expected) = schema.get("const") {
            if instance != expected {
                return false;
            }
        }
        if let Some(options) = schema.get("enum").and_then(Value::as_array) {
            if !options.contains(instance) {
                return false;
            }
        }
        if let Some(ty) = schema.get("type").and_then(Value::as_str) {
            let ok = match ty {
                "object" => instance.is_object(),
                "array" => instance.is_array(),
                "string" => instance.is_string(),
                "number" => instance.is_number(),
                "integer" => {
                    instance.is_i64()
                        || instance.is_u64()
                        || instance
                            .as_f64()
                            .map(|n| n.is_finite() && n.fract() == 0.0)
                            .unwrap_or(false)
                }
                "boolean" => instance.is_boolean(),
                "null" => instance.is_null(),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        if let Some(text) = instance.as_str() {
            let chars = text.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
                if chars < min {
                    return false;
                }
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
                if chars > max {
                    return false;
                }
            }
        }
        if let Some(number) = instance.as_f64() {
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                if number < min {
                    return false;
                }
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                if number > max {
                    return false;
                }
            }
            if let Some(exclusive) = schema.get("exclusiveMinimum").and_then(Value::as_f64) {
                if number <= exclusive {
                    return false;
                }
            }
        }
        if let Some(array) = instance.as_array() {
            let len = array.len() as u64;
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
                if len < min {
                    return false;
                }
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
                if len > max {
                    return false;
                }
            }
            if let Some(items) = schema.get("items") {
                if !array.iter().all(|item| schema_accepts(items, item)) {
                    return false;
                }
            }
        }
        if let Some(object) = instance.as_object() {
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                if required
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|field| !object.contains_key(field))
                {
                    return false;
                }
            }
            let closed = schema.get("additionalProperties") == Some(&Value::Bool(false));
            let properties = schema.get("properties").and_then(Value::as_object);
            for (key, value) in object {
                match properties.and_then(|props| props.get(key)) {
                    Some(prop_schema) => {
                        if !schema_accepts(prop_schema, value) {
                            return false;
                        }
                    }
                    None if closed => return false,
                    None => {}
                }
            }
        }
        true
    }

    #[test]
    fn schemas_are_closed_and_aligned_with_action_defs() {
        let schema = action_json_schema();
        let branches = schema["oneOf"].as_array().unwrap();
        assert_eq!(branches.len(), 3);
        assert_eq!(branches[0]["additionalProperties"], false);
        assert_eq!(branches[1]["additionalProperties"], false);
        assert_eq!(branches[0]["required"], json!(["answer"]));
        assert_eq!(branches[1]["required"], json!(["steps"]));
        assert_eq!(branches[2]["minItems"], 1);
        assert_eq!(branches[2]["maxItems"], MAX_STEPS);

        let items = &branches[2]["items"];
        let variants = items["oneOf"].as_array().unwrap();
        // 14 actions, with click/double_click/right_click split into
        // no-coordinate and paired-coordinate branches (+3 branches).
        assert_eq!(variants.len(), 17);
        let names: Vec<&str> = variants
            .iter()
            .filter_map(|v| v["properties"]["action"]["const"].as_str())
            .collect();
        for action in [
            "open",
            "move",
            "click",
            "double_click",
            "right_click",
            "scroll",
            "press",
            "type",
            "label",
            "box",
            "line",
            "copy_region",
            "record",
            "wait",
        ] {
            assert!(names.contains(&action), "missing action branch {action}");
        }
        let point = point_json_schema();
        assert_eq!(point["minItems"], 2);
        assert_eq!(point["maxItems"], 2);
        assert_eq!(point["items"]["minimum"], 0);
        assert_eq!(point["items"]["maximum"], 1000);
    }

    #[test]
    fn schema_valid_actions_parse_and_validate() {
        let schema = action_json_schema();
        let actions = vec![
            Action::Open {
                text: "calculator".into(),
            },
            Action::Move { x: 0.0, y: 1000.0 },
            Action::Click { x: None, y: None },
            Action::Click {
                x: Some(10.0),
                y: Some(20.0),
            },
            Action::DoubleClick { x: None, y: None },
            Action::DoubleClick {
                x: Some(0.0),
                y: Some(1000.0),
            },
            Action::RightClick { x: None, y: None },
            Action::RightClick {
                x: Some(999.0),
                y: Some(1.0),
            },
            Action::Scroll { dy: -3000 },
            Action::Scroll { dy: 3000 },
            Action::Press {
                text: "primary+t".into(),
            },
            Action::Type {
                text: "Hello".into(),
            },
            Action::Label {
                text: "Hi".into(),
                x: 500.0,
                y: 400.0,
            },
            Action::Box {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0,
                text: Some("Save".into()),
            },
            Action::Box {
                x: 10.0,
                y: 10.0,
                w: 100.0,
                h: 50.0,
                text: None,
            },
            Action::Line {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0,
                text: None,
            },
            Action::CopyRegion {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 1000.0,
            },
            Action::Record { seconds: 1 },
            Action::Record { seconds: 15 },
            Action::Wait { seconds: 0.0 },
            Action::Wait { seconds: 10.0 },
        ];
        for action in &actions {
            validate_action(action).unwrap();
            let value = action.to_value();
            assert!(
                schema_accepts(&schema, &json!({ "steps": [value.clone()] })),
                "steps-only schema rejected {value}"
            );
            assert!(
                schema_accepts(&schema, &json!([value.clone()])),
                "bare-array schema rejected {value}"
            );
            assert!(
                schema_accepts(
                    &schema,
                    &json!({ "answer": "done", "steps": [value.clone()] })
                ),
                "answer+steps schema rejected {value}"
            );
            assert_eq!(Action::from_value(&value).unwrap(), *action);
            assert_eq!(
                serde_json::from_value::<Action>(value.clone()).unwrap(),
                *action
            );
            assert!(Action::parse_steps_value(&json!([value.clone()])).is_ok());
        }
        for reply in [
            json!({"answer": "just an answer"}),
            json!({"steps": [{"action": "wait", "seconds": 0}]}),
            json!([{"action": "wait", "seconds": 0}]),
            json!({"answer": "ok", "steps": [{"action": "scroll", "dy": 600}]}),
        ] {
            assert!(schema_accepts(&schema, &reply), "reply {reply}");
        }
        let valid_point = point_json_schema();
        for point in [json!([0, 0]), json!([250.5, 750.25]), json!([1000, 1000])] {
            assert!(schema_accepts(&valid_point, &point), "point {point}");
        }
    }

    #[test]
    fn schema_rejects_invalid_shapes_and_parser_agrees() {
        let schema = action_json_schema();
        let wait_zero = json!({"action": "wait", "seconds": 0});
        let nine = json!(vec![wait_zero; 9]);
        let invalid_replies = vec![
            json!({}),
            json!({"answer": 5}),
            json!({"answer": "ok", "confirmed": true}),
            json!({"answer": "ok", "steps": []}),
            json!({"steps": []}),
            json!({"steps": "scroll"}),
            json!({"steps": null}),
            json!([]),
            nine.clone(),
            json!({"steps": nine}),
            json!({"steps": [{"action": "explode"}]}),
            json!({"answer": "x".repeat(2001)}),
        ];
        for reply in invalid_replies {
            assert!(!schema_accepts(&schema, &reply), "reply {reply}");
        }

        let invalid_actions = vec![
            json!({"action": "type"}),
            json!({"action": "type", "text": ""}),
            json!({"action": "type", "text": "a".repeat(5001)}),
            json!({"action": "type", "text": "a", "extra": 1}),
            json!({"action": "press", "text": ""}),
            json!({"action": "open", "text": "terminal"}),
            json!({"action": "move", "x": 0}),
            json!({"action": "move", "x": -1, "y": 0}),
            json!({"action": "click", "x": 10}),
            json!({"action": "click", "y": 10}),
            json!({"action": "click", "x": 0, "y": 1001}),
            json!({"action": "double_click", "x": 1001, "y": 0}),
            json!({"action": "right_click", "x": 0, "y": -0.1}),
            json!({"action": "scroll", "dy": 3001}),
            json!({"action": "scroll", "dy": 600.5}),
            json!({"action": "label"}),
            json!({"action": "label", "text": ""}),
            json!({"action": "label", "text": "x", "x": 1001, "y": 0}),
            json!({"action": "box", "x": 0, "y": 0, "w": 0, "h": 10}),
            json!({"action": "box", "x": 0, "y": 0, "w": 10, "h": -1}),
            json!({"action": "line", "x": 0, "y": 0, "w": 1001, "h": 10}),
            json!({"action": "box", "x": 0, "y": 0, "w": 10, "h": 10, "text": ""}),
            json!({"action": "copy_region", "x": 0, "y": 0, "w": 10}),
            json!({"action": "copy_region", "x": 0, "y": 0, "w": 10, "h": 0}),
            json!({"action": "record", "seconds": 0}),
            json!({"action": "record", "seconds": 16}),
            json!({"action": "record", "seconds": 1.5}),
            json!({"action": "wait", "seconds": -0.1}),
            json!({"action": "wait", "seconds": 10.1}),
        ];
        for action in invalid_actions {
            let step = json!({ "steps": [{ "action": "wait", "seconds": 0 }, action.clone()] });
            assert!(!schema_accepts(&schema, &step), "schema accepted {action}");
            assert!(
                Action::from_value(&action).is_err(),
                "parser accepted {action}"
            );
        }

        // Region sum bounds cannot be expressed in JSON Schema; the Rust
        // validator remains the source of truth and rejects them.
        for action in [
            json!({"action": "box", "x": 900, "y": 0, "w": 200, "h": 10}),
            json!({"action": "copy_region", "x": 0, "y": 990, "w": 10, "h": 20}),
        ] {
            assert!(schema_accepts(
                &schema,
                &json!({ "steps": [action.clone()] })
            ));
            assert!(Action::from_value(&action).is_err());
        }

        let point = point_json_schema();
        for bad in [
            json!([-1, 0]),
            json!([0, 1001]),
            json!([1]),
            json!([1, 2, 3]),
            json!([1, "2"]),
            json!({"x": 1, "y": 2}),
        ] {
            assert!(!schema_accepts(&point, &bad), "point {bad}");
        }
    }
}
