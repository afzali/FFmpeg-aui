//! Composite widgets: an ordered chain of widgets that behaves as one widget.
//!
//! A composite is plain JSON (see `widgets/*.json`). Its parameters are the children's
//! parameters prefixed with the step name (`cut.start`), plus one shared `input` and
//! `output`. All steps edit the same pipeline, so the result is one FFmpeg command.

use std::collections::BTreeSet;
use std::sync::Arc;

use aui_core::manifest::{ActionSpec, Layout, Manifest, ViewSpec};
use aui_core::param::MediaKind;
use aui_core::runtime::{Command, Issue, State, WidgetError, WidgetLogic};
use aui_core::{MediaInfo, Pipeline};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::common::{input_param, output_param};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompositeSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_version")]
    pub version: String,
    pub steps: Vec<CompositeStep>,
    /// Default values for prefixed parameters, e.g. `{"compress.quality": "small"}`.
    #[serde(default)]
    pub presets: Map<String, Value>,
}

fn default_version() -> String {
    "0.1.0".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompositeStep {
    pub prefix: String,
    pub widget: String,
    #[serde(default)]
    pub label: Option<String>,
}

struct Step {
    prefix: String,
    logic: Arc<dyn WidgetLogic>,
}

pub struct Composite {
    manifest: Manifest,
    steps: Vec<Step>,
}

const IO: [&str; 2] = ["input", "output"];

fn remap(layout: &Layout, prefix: &str) -> Option<Layout> {
    let p = |id: &str| format!("{prefix}.{id}");
    let children = |items: &[Layout]| -> Vec<Layout> { items.iter().filter_map(|c| remap(c, prefix)).collect() };
    match layout {
        Layout::Param { id } if IO.contains(&id.as_str()) => None,
        Layout::Param { id } => Some(Layout::Param { id: p(id) }),
        Layout::Timeline { start, end } => Some(Layout::Timeline { start: p(start), end: p(end) }),
        Layout::Preview | Layout::Controls => None,
        Layout::Column { children: c } => Some(Layout::Column { children: children(c) }).filter(|l| !is_empty(l)),
        Layout::Row { children: c } => Some(Layout::Row { children: children(c) }).filter(|l| !is_empty(l)),
        Layout::Group { title, children: c } => {
            Some(Layout::Group { title: title.clone(), children: children(c) }).filter(|l| !is_empty(l))
        }
    }
}

fn is_empty(l: &Layout) -> bool {
    matches!(l, Layout::Column { children } | Layout::Row { children } | Layout::Group { children, .. } if children.is_empty())
}

fn prefix_command(cmd: &Command, prefix: &str) -> Command {
    let mut out = cmd.clone();
    let pre = |k: &str| if IO.contains(&k) { k.to_string() } else { format!("{prefix}.{k}") };
    match cmd.action.as_str() {
        "set" => {
            if let Some(Value::String(param)) = cmd.args.get("param") {
                out.args.insert("param".into(), Value::String(pre(param)));
            }
        }
        "set_many" => out.args = cmd.args.iter().map(|(k, v)| (pre(k), v.clone())).collect(),
        action => out.action = format!("{prefix}.{action}"),
    }
    out
}

impl Composite {
    pub fn new(spec: &CompositeSpec, children: Vec<Arc<dyn WidgetLogic>>) -> Result<Self, String> {
        if spec.steps.is_empty() || spec.steps.len() != children.len() {
            return Err("a composite widget needs at least one step".into());
        }
        let mut seen = BTreeSet::new();
        for s in &spec.steps {
            if s.prefix.is_empty() || s.prefix.contains('.') || !seen.insert(s.prefix.clone()) {
                return Err(format!("step prefix `{}` must be unique, non-empty and without dots", s.prefix));
            }
        }
        let first = children[0].manifest();
        let last = children[children.len() - 1].manifest();
        let mut params = vec![
            first.param("input").cloned().unwrap_or_else(|| input_param(MediaKind::Any)),
            last.param("output").cloned().unwrap_or_else(|| output_param(MediaKind::Any)),
        ];
        let mut actions = Vec::new();
        let mut capabilities = Vec::new();
        let mut simple = vec![Layout::group("Files", Layout::params(&IO)), Layout::Preview];
        let mut advanced = simple.clone();
        for (step, child) in spec.steps.iter().zip(&children) {
            let m = child.manifest();
            let label = step.label.clone().unwrap_or_else(|| m.name.clone());
            for p in m.params.iter().filter(|p| !IO.contains(&p.id.as_str())) {
                let mut p = p.clone();
                p.id = format!("{}.{}", step.prefix, p.id);
                p.label = format!("{label} · {}", p.label);
                if let Some(v) = spec.presets.get(&p.id) {
                    p.default = v.clone();
                }
                params.push(p);
            }
            for a in &m.actions {
                actions.push(ActionSpec {
                    name: format!("{}.{}", step.prefix, a.name),
                    description: format!("[{label}] {}", a.description),
                    params: a.params.clone(),
                });
            }
            capabilities.extend(m.capabilities.iter().cloned());
            for (target, view) in [(&mut simple, "simple"), (&mut advanced, "advanced")] {
                if let Some(l) = remap(&m.view(view).layout, &step.prefix) {
                    target.push(Layout::Group { title: label.clone(), children: vec![l] });
                }
            }
        }
        simple.push(Layout::Controls);
        advanced.push(Layout::Controls);
        capabilities.sort();
        capabilities.dedup();
        Ok(Self {
            manifest: Manifest {
                id: spec.id.clone(),
                name: spec.name.clone(),
                version: spec.version.clone(),
                category: "composite".into(),
                description: spec.description.clone(),
                capabilities,
                inspired_by: None,
                params,
                actions,
                views: vec![
                    ViewSpec::new("simple", "Simple", Layout::column(simple)),
                    ViewSpec::new("advanced", "Advanced", Layout::column(advanced)),
                ],
            },
            steps: spec
                .steps
                .iter()
                .zip(children)
                .map(|(s, logic)| Step { prefix: s.prefix.clone(), logic })
                .collect(),
        })
    }

    fn sub_state(step: &Step, state: &State) -> State {
        let mut sub = State::new();
        for io in IO {
            sub.insert(io.into(), state.get(io).cloned().unwrap_or(Value::Null));
        }
        let pre = format!("{}.", step.prefix);
        for (k, v) in state {
            if let Some(rest) = k.strip_prefix(&pre) {
                sub.insert(rest.to_string(), v.clone());
            }
        }
        sub
    }
}

impl WidgetLogic for Composite {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn action(&self, name: &str, args: &Map<String, Value>, state: &State) -> Result<Vec<(String, Value)>, WidgetError> {
        let (prefix, rest) = name.split_once('.').ok_or_else(|| WidgetError::UnknownAction(name.into()))?;
        let step = self
            .steps
            .iter()
            .find(|s| s.prefix == prefix)
            .ok_or_else(|| WidgetError::UnknownAction(name.into()))?;
        let updates = step.logic.action(rest, args, &Self::sub_state(step, state))?;
        Ok(updates
            .into_iter()
            .map(|(k, v)| (if IO.contains(&k.as_str()) { k } else { format!("{prefix}.{k}") }, v))
            .collect())
    }

    fn validate(&self, state: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let mut out: Vec<Issue> = Vec::new();
        for step in &self.steps {
            for mut issue in step.logic.validate(&Self::sub_state(step, state), media) {
                if let Some(p) = &issue.param {
                    if !IO.contains(&p.as_str()) {
                        issue.param = Some(format!("{}.{p}", step.prefix));
                    }
                }
                if let Some(fix) = &mut issue.fix {
                    fix.command = prefix_command(&fix.command, &step.prefix);
                }
                if !out.contains(&issue) {
                    out.push(issue);
                }
            }
        }
        out
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        for step in &self.steps {
            step.logic.build(&Self::sub_state(step, state), p)?;
        }
        Ok(())
    }

    fn default_output(&self, input: &str, state: &State) -> Option<String> {
        let last = self.steps.last()?;
        last.logic.default_output(input, &Self::sub_state(last, state))
    }
}
