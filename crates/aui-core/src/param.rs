//! Parameter specifications.
//!
//! A [`ParamSpec`] is the single source of truth for a widget parameter: the GUI renders
//! a control from it, the AI gets a JSON Schema from it, and every value — typed in the
//! GUI, sent by the AI or passed on the command line — is normalized by [`ParamSpec::coerce`].

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::tf;
use crate::time::{format_seconds_arg, format_time, parse_time};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Audio,
    Image,
    Subtitle,
    Any,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChoiceOption {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ParamKind {
    Number {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
    },
    Integer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
    },
    /// Seconds; accepts numbers and timecodes (`01:30.5`).
    Time,
    Bool,
    Choice { options: Vec<ChoiceOption> },
    Text,
    InputFile { media: MediaKind },
    OutputFile { media: MediaKind },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ParamSpec {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub kind: ParamKind,
    #[serde(default)]
    pub default: Value,
    #[serde(default)]
    pub required: bool,
    /// Hidden in simple views.
    #[serde(default)]
    pub advanced: bool,
}

impl ParamSpec {
    pub fn new(id: impl Into<String>, label: impl Into<String>, kind: ParamKind) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: String::new(),
            kind,
            default: Value::Null,
            required: false,
            advanced: false,
        }
    }

    pub fn choice(id: &str, label: &str, options: &[(&str, &str)]) -> Self {
        let options = options
            .iter()
            .map(|(v, l)| ChoiceOption { value: v.to_string(), label: l.to_string(), description: None })
            .collect();
        Self::new(id, label, ParamKind::Choice { options })
    }

    pub fn describe(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn default_value(mut self, value: impl Into<Value>) -> Self {
        self.default = value.into();
        self
    }

    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    pub fn advanced(mut self) -> Self {
        self.advanced = true;
        self
    }

    pub fn is_file(&self) -> bool {
        matches!(self.kind, ParamKind::InputFile { .. } | ParamKind::OutputFile { .. })
    }

    /// JSON Schema for this parameter (used for AI tool definitions).
    pub fn json_schema(&self) -> Value {
        let mut schema = match &self.kind {
            ParamKind::Number { min, max, .. } => {
                let mut o = Map::new();
                o.insert("type".into(), json!("number"));
                if let Some(m) = min {
                    o.insert("minimum".into(), json!(m));
                }
                if let Some(m) = max {
                    o.insert("maximum".into(), json!(m));
                }
                Value::Object(o)
            }
            ParamKind::Integer { min, max } => {
                let mut o = Map::new();
                o.insert("type".into(), json!("integer"));
                if let Some(m) = min {
                    o.insert("minimum".into(), json!(m));
                }
                if let Some(m) = max {
                    o.insert("maximum".into(), json!(m));
                }
                Value::Object(o)
            }
            ParamKind::Time => json!({ "type": ["number", "string"] }),
            ParamKind::Bool => json!({ "type": "boolean" }),
            ParamKind::Choice { options } => {
                json!({ "type": "string", "enum": options.iter().map(|o| o.value.clone()).collect::<Vec<_>>() })
            }
            ParamKind::Text | ParamKind::InputFile { .. } | ParamKind::OutputFile { .. } => json!({ "type": "string" }),
        };
        let mut desc = self.label.clone();
        if !self.description.is_empty() {
            desc.push_str(". ");
            desc.push_str(&self.description);
        }
        match &self.kind {
            ParamKind::Time => desc.push_str(" (seconds, or a timecode like 00:01:30.5)"),
            ParamKind::Number { unit: Some(u), .. } => desc.push_str(&format!(" (unit: {u})")),
            ParamKind::Choice { options } => {
                let labels: Vec<String> = options.iter().map(|o| format!("{} = {}", o.value, o.label)).collect();
                desc.push_str(&format!(" Options: {}.", labels.join("; ")));
            }
            ParamKind::InputFile { .. } => desc.push_str(" (absolute file path)"),
            ParamKind::OutputFile { .. } => desc.push_str(" (absolute file path; the extension selects the container)"),
            _ => {}
        }
        let obj = schema.as_object_mut().expect("schema is an object");
        obj.insert("description".into(), json!(desc));
        if !self.default.is_null() {
            obj.insert("default".into(), self.default.clone());
        }
        schema
    }

    /// Validates and normalizes a raw value. Empty strings and `null` mean "unset".
    pub fn coerce(&self, value: &Value) -> Result<Value, String> {
        if value.is_null() || matches!(value, Value::String(s) if s.trim().is_empty()) {
            return Ok(Value::Null);
        }
        match &self.kind {
            ParamKind::Number { min, max, .. } => {
                let n = as_f64(value)
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| tf!("expected a number, got {1}", value))?;
                if let Some(m) = min {
                    if n < *m {
                        return Err(tf!("must be at least {1}", m));
                    }
                }
                if let Some(m) = max {
                    if n > *m {
                        return Err(tf!("must be at most {1}", m));
                    }
                }
                Ok(json!(n))
            }
            ParamKind::Integer { min, max } => {
                let n = as_f64(value)
                    .filter(|n| n.is_finite() && n.fract() == 0.0)
                    .ok_or_else(|| tf!("expected a whole number, got {1}", value))?;
                let i = n as i64;
                if let Some(m) = min {
                    if i < *m {
                        return Err(tf!("must be at least {1}", m));
                    }
                }
                if let Some(m) = max {
                    if i > *m {
                        return Err(tf!("must be at most {1}", m));
                    }
                }
                Ok(json!(i))
            }
            ParamKind::Time => {
                let t = match value {
                    Value::Number(n) => n.as_f64().filter(|n| n.is_finite() && *n >= 0.0),
                    Value::String(s) => parse_time(s),
                    _ => None,
                }
                .ok_or_else(|| tf!("expected seconds or a timecode like 00:01:30.5, got {1}", value))?;
                Ok(json!(t))
            }
            ParamKind::Bool => {
                let b = match value {
                    Value::Bool(b) => Some(*b),
                    Value::Number(n) => n.as_i64().and_then(|i| match i {
                        0 => Some(false),
                        1 => Some(true),
                        _ => None,
                    }),
                    Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                        "true" | "1" | "yes" | "on" => Some(true),
                        "false" | "0" | "no" | "off" => Some(false),
                        _ => None,
                    },
                    _ => None,
                };
                b.map(Value::Bool).ok_or_else(|| tf!("expected true or false, got {1}", value))
            }
            ParamKind::Choice { options } => {
                let s = scalar_string(value).ok_or_else(|| tf!("expected text, got {1}", value))?;
                let s = s.trim();
                options
                    .iter()
                    .find(|o| o.value == s)
                    .or_else(|| {
                        options
                            .iter()
                            .find(|o| o.value.eq_ignore_ascii_case(s) || o.label.eq_ignore_ascii_case(s))
                    })
                    .map(|o| json!(o.value))
                    .ok_or_else(|| {
                        let values: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
                        tf!("expected one of: {1}", values.join(", "))
                    })
            }
            ParamKind::Text => scalar_string(value).map(Value::String).ok_or_else(|| tf!("expected text, got {1}", value)),
            ParamKind::InputFile { .. } | ParamKind::OutputFile { .. } => {
                let s = scalar_string(value).ok_or_else(|| tf!("expected a file path, got {1}", value))?;
                // Windows "Copy as path" wraps paths in quotes.
                let s = s.trim().trim_matches('"').trim();
                if s.is_empty() {
                    Ok(Value::Null)
                } else {
                    Ok(json!(s))
                }
            }
        }
    }

    /// Human-readable value for UI fields.
    pub fn display(&self, value: &Value) -> String {
        match (&self.kind, value) {
            (_, Value::Null) => String::new(),
            (ParamKind::Time, Value::Number(n)) => format_time(n.as_f64().unwrap_or(0.0)),
            (ParamKind::Choice { options }, Value::String(s)) => {
                options.iter().find(|o| &o.value == s).map(|o| o.label.clone()).unwrap_or_else(|| s.clone())
            }
            (_, v) => plain(v),
        }
    }

    /// Value as an FFmpeg argument string.
    pub fn arg_string(&self, value: &Value) -> String {
        match (&self.kind, value) {
            (ParamKind::Time, Value::Number(n)) => format_seconds_arg(n.as_f64().unwrap_or(0.0)),
            (_, Value::Bool(b)) => if *b { "1" } else { "0" }.to_string(),
            (_, v) => plain(v),
        }
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn scalar_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(plain(&Value::Number(n.clone()))),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            (None, Some(f)) => f.to_string(),
            _ => n.to_string(),
        },
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_accepts_numbers_and_timecodes() {
        let p = ParamSpec::new("start", "Start", ParamKind::Time);
        assert_eq!(p.coerce(&json!(12)).unwrap(), json!(12.0));
        assert_eq!(p.coerce(&json!("1:30")).unwrap(), json!(90.0));
        assert_eq!(p.coerce(&json!("")).unwrap(), Value::Null);
        assert!(p.coerce(&json!("abc")).is_err());
        assert_eq!(p.display(&json!(90.0)), "00:01:30");
        assert_eq!(p.arg_string(&json!(90.5)), "90.5");
    }

    #[test]
    fn choice_accepts_value_or_label() {
        let p = ParamSpec::choice("mode", "Mode", &[("fast", "Fast (no re-encode)"), ("accurate", "Accurate")]);
        assert_eq!(p.coerce(&json!("fast")).unwrap(), json!("fast"));
        assert_eq!(p.coerce(&json!("ACCURATE")).unwrap(), json!("accurate"));
        assert_eq!(p.coerce(&json!("Fast (no re-encode)")).unwrap(), json!("fast"));
        assert!(p.coerce(&json!("slow")).is_err());
    }

    #[test]
    fn integer_range_and_paths() {
        let p = ParamSpec::new("crf", "CRF", ParamKind::Integer { min: Some(0), max: Some(51) });
        assert_eq!(p.coerce(&json!("23")).unwrap(), json!(23));
        assert!(p.coerce(&json!(52)).is_err());
        assert!(p.coerce(&json!(2.5)).is_err());
        let f = ParamSpec::new("input", "Input", ParamKind::InputFile { media: MediaKind::Video });
        assert_eq!(f.coerce(&json!("\"C:\\a b.mp4\"")).unwrap(), json!("C:\\a b.mp4"));
    }
}
