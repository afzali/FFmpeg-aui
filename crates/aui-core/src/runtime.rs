//! The command bus.
//!
//! [`WidgetLogic`] is what a widget author implements. [`WidgetInstance`] holds the
//! state of one open widget and applies [`Command`]s to it — the same commands whether
//! they come from a GUI control, an AI tool call or a script. Every state change is
//! validated through the parameter specs and recorded for undo/redo.

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::manifest::Manifest;
use crate::media::MediaInfo;
use crate::pipeline::Pipeline;

pub type State = Map<String, Value>;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Human,
    Ai,
    #[default]
    Code,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Command {
    /// Optional correlation id, echoed back in replies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub action: String,
    #[serde(default)]
    pub args: Map<String, Value>,
    #[serde(default)]
    pub origin: Origin,
}

impl Command {
    pub fn new(action: &str) -> Self {
        Self { action: action.into(), ..Default::default() }
    }

    pub fn arg(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.args.insert(key.into(), value.into());
        self
    }

    pub fn set(param: &str, value: impl Into<Value>) -> Self {
        Self::new("set").arg("param", param).arg("value", value)
    }

    pub fn from(mut self, origin: Origin) -> Self {
        self.origin = origin;
        self
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

/// A suggested recovery: a command that the user, the AI or a script can apply as-is.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Fix {
    pub label: String,
    pub command: Command,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Issue {
    pub severity: Severity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
}

impl Issue {
    fn new(severity: Severity, param: Option<&str>, message: impl Into<String>) -> Self {
        Self { severity, param: param.map(str::to_string), message: message.into(), fix: None }
    }
    pub fn error(param: Option<&str>, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, param, message)
    }
    pub fn warning(param: Option<&str>, message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, param, message)
    }
    pub fn info(param: Option<&str>, message: impl Into<String>) -> Self {
        Self::new(Severity::Info, param, message)
    }
    pub fn with_fix(mut self, label: &str, command: Command) -> Self {
        self.fix = Some(Fix { label: label.into(), command });
        self
    }
}

#[derive(Debug)]
pub enum WidgetError {
    UnknownAction(String),
    UnknownParam(String),
    InvalidValue { param: String, message: String },
    MissingArg(String),
    Plan(String),
    NothingToUndo,
    NothingToRedo,
}

impl std::fmt::Display for WidgetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::tf;
        let text = match self {
            WidgetError::UnknownAction(a) => tf!("unknown action `{1}`", a),
            WidgetError::UnknownParam(p) => tf!("unknown parameter `{1}`", p),
            WidgetError::InvalidValue { param, message } => tf!("invalid value for `{1}`: {2}", param, message),
            WidgetError::MissingArg(a) => tf!("missing argument `{1}`", a),
            WidgetError::Plan(m) => m.clone(),
            WidgetError::NothingToUndo => crate::i18n::tr("nothing to undo"),
            WidgetError::NothingToRedo => crate::i18n::tr("nothing to redo"),
        };
        f.write_str(&text)
    }
}

impl std::error::Error for WidgetError {}

/// Behaviour of a widget. Parameters named `input` and `output` are the widget's
/// primary input and output files; the runtime builds the pipeline from them.
pub trait WidgetLogic: Send + Sync {
    fn manifest(&self) -> &Manifest;

    /// Widget-specific actions, translated into parameter updates.
    fn action(&self, name: &str, args: &Map<String, Value>, state: &State) -> Result<Vec<(String, Value)>, WidgetError> {
        let _ = (args, state);
        Err(WidgetError::UnknownAction(name.to_string()))
    }

    /// Semantic checks that need the input's media info.
    fn validate(&self, state: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let _ = (state, media);
        Vec::new()
    }

    /// Contributes this widget's processing to the pipeline.
    fn build(&self, state: &State, pipeline: &mut Pipeline) -> Result<(), WidgetError>;

    /// Output path suggested when the input is set and no output was chosen.
    fn default_output(&self, input: &str, state: &State) -> Option<String> {
        let _ = (input, state);
        None
    }
}

/// `C:\v\talk.mp4` + `-cut` → `C:\v\talk-cut.mp4`.
pub fn derive_output(input: &str, suffix: &str, ext: Option<&str>) -> String {
    let p = Path::new(input);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("output");
    let ext = ext
        .map(str::to_string)
        .or_else(|| p.extension().and_then(|e| e.to_str()).map(str::to_string))
        .unwrap_or_else(|| "mp4".into());
    p.with_file_name(format!("{stem}{suffix}.{ext}")).to_string_lossy().into_owned()
}

pub fn get_f64(state: &State, key: &str) -> Option<f64> {
    state.get(key).and_then(Value::as_f64)
}

pub fn get_str<'a>(state: &'a State, key: &str) -> Option<&'a str> {
    state.get(key).and_then(Value::as_str)
}

pub fn get_bool(state: &State, key: &str, default: bool) -> bool {
    state.get(key).and_then(Value::as_bool).unwrap_or(default)
}

pub fn defaults(manifest: &Manifest) -> State {
    manifest
        .params
        .iter()
        .map(|p| (p.id.clone(), p.coerce(&p.default).unwrap_or(Value::Null)))
        .collect()
}

const STATE_ACTIONS: &[&str] = &["set", "set_many", "reset", "undo", "redo"];

pub struct WidgetInstance {
    logic: Arc<dyn WidgetLogic>,
    state: State,
    undo: Vec<State>,
    redo: Vec<State>,
}

impl WidgetInstance {
    pub fn new(logic: Arc<dyn WidgetLogic>) -> Self {
        let state = defaults(logic.manifest());
        Self { logic, state, undo: Vec::new(), redo: Vec::new() }
    }

    pub fn logic(&self) -> &Arc<dyn WidgetLogic> {
        &self.logic
    }

    pub fn manifest(&self) -> &Manifest {
        self.logic.manifest()
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn get(&self, id: &str) -> Option<&Value> {
        self.state.get(id).filter(|v| !v.is_null())
    }

    /// True for actions that [`apply`](Self::apply) handles itself or delegates to the widget.
    pub fn handles(&self, action: &str) -> bool {
        STATE_ACTIONS.contains(&action) || self.manifest().actions.iter().any(|a| a.name == action)
    }

    /// Applies a state-changing command atomically. Returns the ids of changed parameters.
    pub fn apply(&mut self, cmd: &Command) -> Result<Vec<String>, WidgetError> {
        let updates: Vec<(String, Value)> = match cmd.action.as_str() {
            "set" => {
                let param = cmd
                    .args
                    .get("param")
                    .and_then(Value::as_str)
                    .ok_or_else(|| WidgetError::MissingArg("param".into()))?;
                vec![(param.to_string(), cmd.args.get("value").cloned().unwrap_or(Value::Null))]
            }
            "set_many" => match cmd.args.get("values") {
                Some(Value::Object(m)) => m.clone().into_iter().collect(),
                _ => cmd.args.clone().into_iter().collect(),
            },
            "reset" => {
                let d = defaults(self.manifest());
                return Ok(self.replace(d));
            }
            "undo" => {
                let prev = self.undo.pop().ok_or(WidgetError::NothingToUndo)?;
                let changed = diff(&self.state, &prev);
                self.redo.push(std::mem::replace(&mut self.state, prev));
                return Ok(changed);
            }
            "redo" => {
                let next = self.redo.pop().ok_or(WidgetError::NothingToRedo)?;
                let changed = diff(&self.state, &next);
                self.undo.push(std::mem::replace(&mut self.state, next));
                return Ok(changed);
            }
            name => self.logic.action(name, &cmd.args, &self.state)?,
        };
        let mut next = self.state.clone();
        for (id, raw) in updates {
            let spec = self.manifest().param(&id).ok_or_else(|| WidgetError::UnknownParam(id.clone()))?;
            let value = spec
                .coerce(&raw)
                .map_err(|message| WidgetError::InvalidValue { param: id.clone(), message })?;
            next.insert(id, value);
        }
        Ok(self.replace(next))
    }

    /// Sets a derived value without creating an undo step.
    pub fn amend(&mut self, id: &str, value: Value) -> Result<(), WidgetError> {
        let spec = self.manifest().param(id).ok_or_else(|| WidgetError::UnknownParam(id.into()))?;
        let value = spec
            .coerce(&value)
            .map_err(|message| WidgetError::InvalidValue { param: id.into(), message })?;
        self.state.insert(id.to_string(), value);
        Ok(())
    }

    fn replace(&mut self, next: State) -> Vec<String> {
        let changed = diff(&self.state, &next);
        if !changed.is_empty() {
            self.undo.push(std::mem::replace(&mut self.state, next));
            self.redo.clear();
        }
        changed
    }
}

fn diff(a: &State, b: &State) -> Vec<String> {
    let mut keys: Vec<String> = a.keys().chain(b.keys()).cloned().collect();
    keys.dedup();
    let mut seen = std::collections::HashSet::new();
    keys.retain(|k| seen.insert(k.clone()) && a.get(k) != b.get(k));
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::param::{ParamKind, ParamSpec};
    use serde_json::json;

    struct Dummy(Manifest);
    impl WidgetLogic for Dummy {
        fn manifest(&self) -> &Manifest {
            &self.0
        }
        fn build(&self, _: &State, _: &mut Pipeline) -> Result<(), WidgetError> {
            Ok(())
        }
    }

    fn instance() -> WidgetInstance {
        let m = Manifest {
            id: "t".into(),
            name: "T".into(),
            version: "0".into(),
            category: "test".into(),
            description: String::new(),
            capabilities: vec![],
            inspired_by: None,
            params: vec![
                ParamSpec::new("start", "Start", ParamKind::Time).default_value(0.0),
                ParamSpec::new("end", "End", ParamKind::Time),
            ],
            actions: vec![],
            views: vec![],
        };
        WidgetInstance::new(Arc::new(Dummy(m)))
    }

    #[test]
    fn set_many_is_atomic_and_undoable() {
        let mut w = instance();
        let changed = w.apply(&Command::new("set_many").arg("start", "0:10").arg("end", 20)).unwrap();
        assert_eq!(changed, vec!["start", "end"]);
        assert_eq!(w.state()["start"], json!(10.0));

        // One bad value rejects the whole command.
        assert!(w.apply(&Command::new("set_many").arg("start", 5).arg("end", "bad")).is_err());
        assert_eq!(w.state()["start"], json!(10.0));

        w.apply(&Command::new("undo")).unwrap();
        assert_eq!(w.state()["start"], json!(0.0));
        w.apply(&Command::new("redo")).unwrap();
        assert_eq!(w.state()["end"], json!(20.0));
    }
}
