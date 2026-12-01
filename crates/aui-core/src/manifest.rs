//! The widget manifest: the static part of the widget contract.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::param::{MediaKind, ParamKind, ParamSpec};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionSpec {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub params: Vec<ParamSpec>,
}

impl ActionSpec {
    pub fn new(name: &str, description: &str) -> Self {
        Self { name: name.into(), description: description.into(), params: Vec::new() }
    }

    pub fn param(mut self, p: ParamSpec) -> Self {
        self.params.push(p);
        self
    }
}

/// Declarative UI layout. Renderers (Slint today) turn this tree into widgets.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Layout {
    Column { children: Vec<Layout> },
    Row { children: Vec<Layout> },
    Group { title: String, children: Vec<Layout> },
    Param { id: String },
    /// A range selector bound to two time parameters.
    Timeline { start: String, end: String },
    /// Still-frame preview of the input.
    Preview,
    /// Run / cancel / progress.
    Controls,
}

impl Layout {
    pub fn column(children: Vec<Layout>) -> Self {
        Layout::Column { children }
    }
    pub fn row(children: Vec<Layout>) -> Self {
        Layout::Row { children }
    }
    pub fn group(title: &str, children: Vec<Layout>) -> Self {
        Layout::Group { title: title.into(), children }
    }
    pub fn param(id: &str) -> Self {
        Layout::Param { id: id.into() }
    }
    pub fn params(ids: &[&str]) -> Vec<Layout> {
        ids.iter().map(|id| Layout::param(id)).collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ViewSpec {
    pub id: String,
    pub label: String,
    pub layout: Layout,
}

impl ViewSpec {
    pub fn new(id: &str, label: &str, layout: Layout) -> Self {
        Self { id: id.into(), label: label.into(), layout }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub category: String,
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Application whose interaction pattern this widget follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspired_by: Option<String>,
    pub params: Vec<ParamSpec>,
    /// Widget-specific actions (standard actions are added by the runtime).
    #[serde(default)]
    pub actions: Vec<ActionSpec>,
    #[serde(default)]
    pub views: Vec<ViewSpec>,
}

impl Manifest {
    pub fn param(&self, id: &str) -> Option<&ParamSpec> {
        self.params.iter().find(|p| p.id == id)
    }

    pub fn view_ids(&self) -> Vec<String> {
        if self.views.is_empty() {
            vec!["simple".into(), "advanced".into()]
        } else {
            self.views.iter().map(|v| v.id.clone()).collect()
        }
    }

    /// A named view, or a generated one when the widget defines none.
    pub fn view(&self, id: &str) -> ViewSpec {
        if let Some(v) = self.views.iter().find(|v| v.id == id) {
            return v.clone();
        }
        if let Some(v) = self.views.first() {
            if id != "advanced" {
                return v.clone();
            }
        }
        self.auto_view(id == "advanced")
    }

    fn auto_view(&self, advanced: bool) -> ViewSpec {
        let files: Vec<Layout> = self.params.iter().filter(|p| p.is_file()).map(|p| Layout::param(&p.id)).collect();
        let settings: Vec<Layout> = self
            .params
            .iter()
            .filter(|p| !p.is_file() && (advanced || !p.advanced))
            .map(|p| Layout::param(&p.id))
            .collect();
        let visual_input = self.params.iter().any(|p| {
            matches!(p.kind, ParamKind::InputFile { media: MediaKind::Video | MediaKind::Image | MediaKind::Any })
        });
        let mut children = vec![Layout::group("Files", files)];
        if visual_input {
            children.push(Layout::Preview);
        }
        if !settings.is_empty() {
            children.push(Layout::group("Settings", settings));
        }
        children.push(Layout::Controls);
        let (id, label) = if advanced { ("advanced", "Advanced") } else { ("simple", "Simple") };
        ViewSpec::new(id, label, Layout::column(children))
    }

    /// Actions every widget understands, handled by the runtime.
    pub fn standard_actions(&self) -> Vec<ActionSpec> {
        let settable: Vec<ParamSpec> = self
            .params
            .iter()
            .cloned()
            .map(|mut p| {
                p.required = false;
                p
            })
            .collect();
        vec![
            ActionSpec {
                name: "set_many".into(),
                description: "Set one or more parameters. Values are validated and normalized; returns the new state.".into(),
                params: settable,
            },
            ActionSpec::new("state", "Return the current parameter values."),
            ActionSpec::new("probe", "Inspect the input file: container, duration and streams."),
            ActionSpec::new("validate", "Check the current settings. Issues may include a suggested fix command."),
            ActionSpec::new("plan", "Return the exact FFmpeg command that would run, without running it."),
            ActionSpec::new("preview", "Render a still frame of the input and return the image path.")
                .param(ParamSpec::new("time", "Time", ParamKind::Time).describe("Defaults to the start parameter, if any")),
            ActionSpec::new("execute", "Run the job and wait for it to finish. Returns the output path."),
            ActionSpec::new("undo", "Undo the last change."),
            ActionSpec::new("redo", "Redo the last undone change."),
            ActionSpec::new("reset", "Reset all parameters to their defaults."),
        ]
    }

    pub fn all_actions(&self) -> Vec<ActionSpec> {
        let mut all = self.standard_actions();
        all.extend(self.actions.iter().cloned());
        all
    }

    /// Tool definitions (name, description, JSON Schema input) for LLM tool use / MCP.
    pub fn tools(&self) -> Vec<Value> {
        self.all_actions()
            .iter()
            .map(|a| {
                let mut props = Map::new();
                let mut required = Vec::new();
                for p in &a.params {
                    props.insert(p.id.clone(), p.json_schema());
                    if p.required {
                        required.push(json!(p.id));
                    }
                }
                json!({
                    "name": tool_name(&self.id, &a.name),
                    "description": format!("[{}] {}", self.name, a.description),
                    "input_schema": { "type": "object", "properties": props, "required": required },
                })
            })
            .collect()
    }
}

/// Tool names must match `^[a-zA-Z0-9_-]{1,64}$`.
pub fn tool_name(widget_id: &str, action: &str) -> String {
    let raw = format!("{widget_id}__{action}");
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .take(64)
        .collect()
}
