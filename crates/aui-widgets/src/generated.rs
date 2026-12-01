//! Generated widgets: any one-in/one-out FFmpeg filter becomes a widget, built at runtime
//! from `ffmpeg -h filter=NAME`. This gives coverage of the whole filter catalogue of the
//! installed build without writing a widget per filter.

use aui_core::graph::{FilterArg, StreamKind};
use aui_core::manifest::Manifest;
use aui_core::param::{ChoiceOption, MediaKind, ParamKind, ParamSpec};
use aui_core::runtime::{derive_output, State, WidgetError, WidgetLogic};
use aui_core::Pipeline;
use aui_ffmpeg::{FilterInfo, FilterOption};
use serde_json::Value;

use crate::common::{input_param, output_param};

pub struct GeneratedFilter {
    manifest: Manifest,
    filter: String,
    kind: StreamKind,
    /// (parameter id, FFmpeg option name)
    options: Vec<(String, String)>,
}

/// Options shown in the simple view; the rest are advanced.
const SIMPLE_LIMIT: usize = 8;

impl GeneratedFilter {
    pub fn from_info(info: &FilterInfo) -> Result<Self, String> {
        let (kind, media) = match info.io.as_str() {
            "V->V" => (StreamKind::Video, MediaKind::Video),
            "A->A" => (StreamKind::Audio, MediaKind::Any),
            other => {
                return Err(format!(
                    "filter `{}` has pads `{other}`; only one-input, one-output filters (V->V, A->A) can become a widget for now",
                    info.name
                ))
            }
        };
        let mut params = vec![input_param(media), output_param(media)];
        let mut options = Vec::new();
        for (i, opt) in info.options.iter().enumerate() {
            let id = if matches!(opt.name.as_str(), "input" | "output") { format!("{}_", opt.name) } else { opt.name.clone() };
            let mut spec = option_param(&id, opt);
            if i >= SIMPLE_LIMIT {
                spec.advanced = true;
            }
            params.push(spec);
            options.push((id, opt.name.clone()));
        }
        let label = humanize(&info.name);
        Ok(Self {
            manifest: Manifest {
                id: format!("filter.{}", info.name),
                name: format!("{label} (FFmpeg filter)"),
                version: "0.1.0".into(),
                category: "generated".into(),
                description: format!("{} Generated from `ffmpeg -h filter={}`.", info.description, info.name),
                capabilities: vec![format!("ffmpeg.filter.{}", info.name)],
                inspired_by: None,
                params,
                actions: vec![],
                views: vec![],
            },
            filter: info.name.clone(),
            kind,
            options,
        })
    }
}

fn humanize(name: &str) -> String {
    let s = name.replace('_', " ");
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => s,
    }
}

fn parse_i64(s: &Option<String>) -> Option<i64> {
    let f: f64 = s.as_ref()?.parse().ok()?;
    (f.is_finite() && f.abs() < 1e15).then_some(f as i64)
}

fn parse_f64(s: &Option<String>) -> Option<f64> {
    let f: f64 = s.as_ref()?.parse().ok()?;
    (f.is_finite() && f.abs() < 1e15).then_some(f)
}

fn option_param(id: &str, opt: &FilterOption) -> ParamSpec {
    let kind = if !opt.constants.is_empty() {
        ParamKind::Choice {
            options: opt
                .constants
                .iter()
                .map(|c| ChoiceOption {
                    value: c.name.clone(),
                    label: c.name.clone(),
                    description: (!c.description.is_empty()).then(|| c.description.clone()),
                })
                .collect(),
        }
    } else {
        match opt.ty.as_str() {
            "boolean" | "bool" => ParamKind::Bool,
            "int" | "int64" | "uint64" | "uint" => ParamKind::Integer { min: parse_i64(&opt.min), max: parse_i64(&opt.max) },
            "float" | "double" => ParamKind::Number { min: parse_f64(&opt.min), max: parse_f64(&opt.max), unit: None },
            "duration" => ParamKind::Time,
            _ => ParamKind::Text,
        }
    };
    let mut description = opt.description.clone();
    if matches!(kind, ParamKind::Text) && opt.ty != "string" {
        description.push_str(&format!(" [{}]", opt.ty));
    }
    if !opt.aliases.is_empty() {
        description.push_str(&format!(" (alias: {})", opt.aliases.join(", ")));
    }
    let mut spec = ParamSpec::new(id, humanize(&opt.name), kind).describe(description);
    let raw = opt.default.clone().filter(|d| !d.is_empty());
    let default = match (&spec.kind, raw) {
        (ParamKind::Choice { .. }, Some(d)) => {
            // FFmpeg prints either the constant's name or its numeric value.
            let by_value = opt.constants.iter().find(|c| c.value == d).map(|c| c.name.clone());
            spec.coerce(&Value::String(d)).ok().or_else(|| by_value.map(Value::String))
        }
        (_, Some(d)) => spec.coerce(&Value::String(d)).ok(),
        (_, None) => None,
    };
    spec.default = default.unwrap_or(Value::Null);
    spec
}

impl WidgetLogic for GeneratedFilter {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        let mut args = Vec::new();
        for (id, option) in &self.options {
            let Some(value) = state.get(id).filter(|v| !v.is_null()) else { continue };
            let spec = self.manifest.param(id).expect("option has a param");
            if *value == spec.default {
                continue;
            }
            args.push(FilterArg::kv(option.clone(), spec.arg_string(value)));
        }
        p.filter(self.kind, &self.filter, args)?;
        let other = if self.kind == StreamKind::Video { StreamKind::Audio } else { StreamKind::Video };
        p.request_copy(other);
        Ok(())
    }

    fn default_output(&self, input: &str, _: &State) -> Option<String> {
        Some(derive_output(input, &format!("-{}", self.filter), None))
    }
}
