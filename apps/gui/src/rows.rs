//! Turns a widget's view (a layout tree) plus its state into rows of controls.
//! Any widget — native, composite or generated from an FFmpeg filter — gets a UI this way.

use std::collections::HashSet;

use aui_core::manifest::{Layout, Manifest};
use aui_core::param::{ParamKind, ParamSpec};
use aui_core::runtime::{Issue, Severity, State};
use aui_widgets::intent::short_time;
use serde_json::Value;
use slint::{Image, ModelRc, SharedString, VecModel};

use aui_core::i18n::{self, tr, tr_label};

use crate::{Ctl, MenuItem, SegmentedItem};

pub struct Built {
    pub left: Vec<Vec<Ctl>>,
    pub right: Vec<Vec<Ctl>>,
    pub range_text: String,
    pub visual: bool,
}

struct Ctx<'a> {
    manifest: &'a Manifest,
    state: &'a State,
    issues: &'a [Issue],
    live: &'a HashSet<String>,
    duration: f64,
    range_text: String,
}

fn issue_for(ctx: &Ctx, id: &str) -> String {
    ctx.issues
        .iter()
        .filter(|i| i.param.as_deref() == Some(id) && i.severity != Severity::Info)
        .map(|i| i.message.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn base(kind: &str, id: &str, label: &str) -> Ctl {
    Ctl { kind: kind.into(), id: id.into(), label: label.into(), ..Default::default() }
}

fn short_label(spec: &ParamSpec) -> String {
    // Composite labels look like "Cut · Start": keep them, they say which step.
    tr_label(&spec.label)
}

fn param_ctl(ctx: &Ctx, id: &str) -> Option<Ctl> {
    let spec = ctx.manifest.param(id)?;
    let value = ctx.state.get(id).cloned().unwrap_or(Value::Null);
    let mut c = base("text", id, &short_label(spec));
    c.hint = tr(&spec.description).into();
    c.value = spec.display(&value).into();
    c.issue = issue_for(ctx, id).into();
    c.live = ctx.live.contains(id);
    match &spec.kind {
        ParamKind::InputFile { .. } => return None,
        ParamKind::OutputFile { .. } => {
            c.kind = "file".into();
            c.label = tr("Save as").into();
            c.hint = SharedString::default();
        }
        ParamKind::Bool => {
            c.kind = "bool".into();
            c.flag = value.as_bool().unwrap_or(false);
        }
        ParamKind::Choice { options } => {
            let index = value
                .as_str()
                .and_then(|v| options.iter().position(|o| o.value == v))
                .unwrap_or(0) as i32;
            c.index = index;
            let chars: usize = options.iter().map(|o| o.label.chars().count()).sum();
            if options.len() <= 4 && chars <= 46 {
                c.kind = "segmented".into();
                let items: Vec<SegmentedItem> = options
                    .iter()
                    .map(|o| SegmentedItem { icon: Image::default(), text: tr(&o.label).into() })
                    .collect();
                let mut items = items;
                let mut vals: Vec<SharedString> = options.iter().map(|o| o.value.clone().into()).collect();
                if i18n::is_rtl() {
                    // Right-to-left: the first option is on the right.
                    items.reverse();
                    vals.reverse();
                    c.index = items.len() as i32 - 1 - c.index;
                }
                c.vals = ModelRc::new(VecModel::from(vals));
                c.seg = ModelRc::new(VecModel::from(items));
            } else {
                c.kind = "dropdown".into();
                let items: Vec<MenuItem> = options
                    .iter()
                    .map(|o| MenuItem {
                        icon: Image::default(),
                        text: tr(&o.label).into(),
                        trailing_text: SharedString::default(),
                        enabled: true,
                    })
                    .collect();
                c.vals = ModelRc::new(VecModel::from(options.iter().map(|o| SharedString::from(o.value.clone())).collect::<Vec<_>>()));
                c.menu = ModelRc::new(VecModel::from(items));
            }
        }
        ParamKind::Time => {
            if c.hint.is_empty() {
                c.hint = tr("Seconds, or 1:30").into();
            }
        }
        _ => {}
    }
    Some(c)
}

fn timeline_ctl(ctx: &mut Ctx, start: &str, end: &str) -> Ctl {
    let s = ctx.state.get(start).and_then(Value::as_f64).unwrap_or(0.0);
    let e = ctx.state.get(end).and_then(Value::as_f64);
    let total = if ctx.duration > 0.0 { ctx.duration } else { e.unwrap_or(s + 10.0).max(s + 1.0) };
    let e_val = e.unwrap_or(total);
    // The timeline always runs left to right, even in a right-to-left interface: isolate it.
    ctx.range_text = format!("\u{2066}{} → {}   ·   {}\u{2069}", short_time(s), short_time(e_val), short_time((e_val - s).max(0.0)));
    let mut c = base("timeline", start, "Range");
    c.id2 = end.into();
    c.num = s as f32;
    c.num2 = e_val as f32;
    c.total = total as f32;
    c.live = ctx.live.contains(start) || ctx.live.contains(end);
    let issue = [issue_for(ctx, start), issue_for(ctx, end)].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" ");
    c.issue = issue.into();
    c
}

fn walk(ctx: &mut Ctx, layout: &Layout, out: &mut Vec<Vec<Ctl>>, visual: &mut bool) {
    match layout {
        Layout::Column { children } => {
            for c in children {
                walk(ctx, c, out, visual);
            }
        }
        Layout::Group { title, children } => {
            if title != "Files" {
                out.push(vec![base("section", "", &tr_label(title).to_uppercase())]);
            }
            for c in children {
                walk(ctx, c, out, visual);
            }
        }
        Layout::Row { children } => {
            let items: Vec<Ctl> = children
                .iter()
                .filter_map(|c| match c {
                    Layout::Param { id } if id != "output" => param_ctl(ctx, id),
                    _ => None,
                })
                .collect();
            if !items.is_empty() {
                out.push(items);
            }
        }
        Layout::Param { id } if id == "output" => {}
        Layout::Param { id } => {
            if let Some(c) = param_ctl(ctx, id) {
                out.push(vec![c]);
            }
        }
        Layout::Timeline { start, end } => {
            *visual = true;
            out.push(vec![timeline_ctl(ctx, start, end)]);
        }
        Layout::Preview => *visual = true,
        Layout::Controls => {}
    }
}

pub fn build(manifest: &Manifest, view: &str, state: &State, issues: &[Issue], live: &HashSet<String>, duration: f64, stage: bool) -> Built {
    let mut ctx = Ctx { manifest, state, issues, live, duration, range_text: String::new() };
    let mut rows = Vec::new();
    let mut visual = false;
    walk(&mut ctx, &manifest.view(view).layout, &mut rows, &mut visual);
    if let Some(out) = param_ctl(&ctx, "output") {
        rows.push(vec![out]);
    }
    // Drop section titles that have nothing under them.
    let mut cleaned: Vec<Vec<Ctl>> = Vec::new();
    for row in rows {
        let is_section = row.len() == 1 && row[0].kind == "section";
        if is_section && cleaned.last().is_some_and(|r| r.len() == 1 && r[0].kind == "section") {
            cleaned.pop();
        }
        cleaned.push(row);
    }
    if cleaned.last().is_some_and(|r| r.len() == 1 && r[0].kind == "section") {
        cleaned.pop();
    }
    let (left, right): (Vec<Vec<Ctl>>, Vec<Vec<Ctl>>) = if stage {
        cleaned.into_iter().partition(|r| r.iter().any(|c| c.kind == "timeline"))
    } else {
        (cleaned, Vec::new())
    };
    // Segmented controls are wide: side by side they overflow narrow columns, so stack them.
    let stack = |rows: Vec<Vec<Ctl>>, narrow: bool| -> Vec<Vec<Ctl>> {
        rows.into_iter()
            .flat_map(|r| {
                let wide = r.iter().filter(|c| c.kind == "segmented" || c.kind == "dropdown").count();
                if r.len() > 1 && (narrow && wide > 0 || wide > 1) {
                    r.into_iter().map(|c| vec![c]).collect::<Vec<_>>()
                } else {
                    vec![r]
                }
            })
            .collect()
    };
    // Right-to-left: controls that share a row run from the right.
    let mirror = |rows: Vec<Vec<Ctl>>| -> Vec<Vec<Ctl>> {
        rows.into_iter()
            .map(|mut r| {
                if i18n::is_rtl() {
                    r.reverse();
                }
                r
            })
            .collect()
    };
    let (left, right) = (mirror(stack(left, false)), mirror(stack(right, true)));
    Built { left, right, range_text: ctx.range_text, visual }
}
