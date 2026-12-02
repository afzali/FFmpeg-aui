//! Video Cutter — keep a time range of a file. Interaction pattern: LosslessCut.

use aui_core::graph::StreamKind;
use aui_core::manifest::{ActionSpec, Layout, Manifest, ViewSpec};
use aui_core::param::{MediaKind, ParamKind, ParamSpec};
use aui_core::runtime::{derive_output, get_bool, get_f64, get_str, Command, Issue, State, WidgetError, WidgetLogic};
use aui_core::{MediaInfo, Pipeline};
use serde_json::{json, Map, Value};

use aui_core::i18n::tr;
use aui_core::tf;
use crate::common::{input_param, output_param};

pub struct VideoCutter {
    manifest: Manifest,
}

impl VideoCutter {
    pub const ID: &'static str = "media.video.cutter";

    pub fn new() -> Self {
        let params = vec![
            input_param(MediaKind::Video),
            output_param(MediaKind::Video),
            ParamSpec::new("start", "Start", ParamKind::Time)
                .describe("Start of the part to keep")
                .default_value(0.0),
            ParamSpec::new("end", "End", ParamKind::Time).describe("End of the part to keep; empty means the end of the file"),
            ParamSpec::choice("mode", "Cut mode", &[("fast", "Fast (no re-encode)"), ("accurate", "Frame-accurate (re-encode)")])
                .describe("Fast copies the streams and starts at the keyframe before Start; accurate re-encodes for an exact cut")
                .default_value("fast")
                .advanced(),
            ParamSpec::new("keep_audio", "Keep audio", ParamKind::Bool).default_value(true).advanced(),
        ];
        let actions = vec![
            ActionSpec::new("set_range", "Set start and end of the part to keep in one step.")
                .param(ParamSpec::new("start", "Start", ParamKind::Time).required())
                .param(ParamSpec::new("end", "End", ParamKind::Time).describe("Empty for end of file")),
            ActionSpec::new("shift_range", "Move the whole range by a number of seconds (negative moves it earlier).")
                .param(ParamSpec::new("by", "Seconds", ParamKind::Number { min: None, max: None, unit: Some("s".into()) }).required()),
        ];
        let head = vec![
            Layout::group("Files", Layout::params(&["input", "output"])),
            Layout::Preview,
            Layout::Timeline { start: "start".into(), end: "end".into() },
            Layout::row(Layout::params(&["start", "end"])),
        ];
        let simple = Layout::column(head.iter().cloned().chain([Layout::Controls]).collect());
        let advanced = Layout::column(
            head.into_iter()
                .chain([Layout::group("Options", Layout::params(&["mode", "keep_audio"])), Layout::Controls])
                .collect(),
        );
        Self {
            manifest: Manifest {
                id: Self::ID.into(),
                name: "Video Cutter".into(),
                version: "0.1.0".into(),
                category: "video_editing".into(),
                description: "Keep one time range of a video or audio file. Fast mode cuts without re-encoding; \
                              frame-accurate mode re-encodes for an exact start."
                    .into(),
                capabilities: vec!["video.trim".into(), "media.preview".into()],
                inspired_by: Some("LosslessCut".into()),
                params,
                actions,
                views: vec![ViewSpec::new("simple", "Simple", simple), ViewSpec::new("advanced", "Advanced", advanced)],
            },
        }
    }
}

impl Default for VideoCutter {
    fn default() -> Self {
        Self::new()
    }
}

fn arg_f64(args: &Map<String, Value>, key: &str) -> Result<f64, WidgetError> {
    let v = args.get(key).ok_or_else(|| WidgetError::MissingArg(key.into()))?;
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .ok_or_else(|| WidgetError::InvalidValue { param: key.into(), message: "expected a number".into() })
}

impl WidgetLogic for VideoCutter {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn action(&self, name: &str, args: &Map<String, Value>, state: &State) -> Result<Vec<(String, Value)>, WidgetError> {
        match name {
            "set_range" => {
                let start = args.get("start").cloned().ok_or_else(|| WidgetError::MissingArg("start".into()))?;
                let end = args.get("end").cloned().unwrap_or(Value::Null);
                Ok(vec![("start".into(), start), ("end".into(), end)])
            }
            "shift_range" => {
                let by = arg_f64(args, "by")?;
                let start = (get_f64(state, "start").unwrap_or(0.0) + by).max(0.0);
                let mut updates = vec![("start".to_string(), json!(start))];
                if let Some(end) = get_f64(state, "end") {
                    updates.push(("end".into(), json!((end + by).max(start))));
                }
                Ok(updates)
            }
            other => Err(WidgetError::UnknownAction(other.into())),
        }
    }

    fn validate(&self, state: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let mut issues = Vec::new();
        let start = get_f64(state, "start").unwrap_or(0.0);
        let end = get_f64(state, "end");
        if let Some(end) = end {
            if end <= start {
                issues.push(Issue::error(Some("end"), tr("End must be after Start.")));
            }
        }
        if let Some(m) = media {
            if m.main_video().is_none() && m.main_audio().is_none() {
                issues.push(Issue::error(Some("input"), tr("The input has no audio or video stream.")));
            }
            if let Some(d) = m.duration {
                if start >= d {
                    issues.push(
                        Issue::error(Some("start"), tf!("Start is after the end of the file ({1}s).", format!("{d:.2}")))
                            .with_fix(&tr("Start from the beginning"), Command::set("start", 0.0)),
                    );
                }
                if end.is_some_and(|e| e > d + 0.001) {
                    issues.push(
                        Issue::warning(Some("end"), tf!("End is after the end of the file ({1}s).", format!("{d:.2}")))
                            .with_fix(&tr("Cut to the end of the file"), Command::set("end", Value::Null)),
                    );
                }
            }
        }
        if get_str(state, "mode") != Some("accurate") && start > 0.0 {
            issues.push(
                Issue::info(Some("mode"), tr("Fast mode starts at the keyframe before Start, so the cut may begin a little early."))
                    .with_fix(&tr("Use frame-accurate mode"), Command::set("mode", "accurate")),
            );
        }
        issues
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        let start = get_f64(state, "start").unwrap_or(0.0);
        let end = get_f64(state, "end");
        if start > 0.0 {
            p.input().seek = Some(start);
        }
        if let Some(end) = end {
            p.input().to = Some(end);
        }
        let total = end.or(p.media.duration);
        p.expected_duration = total.map(|t| (t - start).max(0.0));
        if !get_bool(state, "keep_audio", true) {
            p.drop_stream(StreamKind::Audio);
        }
        if get_str(state, "mode") != Some("accurate") {
            p.request_copy(StreamKind::Video);
            p.request_copy(StreamKind::Audio);
            p.output_option("avoid_negative_ts", "make_zero");
        }
        Ok(())
    }

    fn default_output(&self, input: &str, _: &State) -> Option<String> {
        Some(derive_output(input, "-cut", None))
    }
}
