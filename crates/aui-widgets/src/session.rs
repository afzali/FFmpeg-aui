//! A session is one open widget plus the FFmpeg provider. [`Session::handle`] is the one
//! entry point for every caller: GUI controls, AI tool calls, scripts and the CLI.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use aui_core::graph::GraphError;
use aui_core::i18n::{self, tr};
use aui_core::tf;
use aui_core::param::ParamKind;
use aui_core::runtime::{Command, Issue, Severity, WidgetError, WidgetInstance, WidgetLogic};
use aui_core::{Graph, MediaInfo, Pipeline};
use aui_ffmpeg::{compile, display_command, Ffmpeg, FfmpegError, Progress};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug)]
pub enum SessionError {
    Widget(WidgetError),
    Ffmpeg(FfmpegError),
    Graph(GraphError),
    Invalid(Vec<Issue>),
}

impl From<WidgetError> for SessionError {
    fn from(e: WidgetError) -> Self {
        SessionError::Widget(e)
    }
}

impl From<FfmpegError> for SessionError {
    fn from(e: FfmpegError) -> Self {
        SessionError::Ffmpeg(e)
    }
}

impl From<GraphError> for SessionError {
    fn from(e: GraphError) -> Self {
        SessionError::Graph(e)
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Widget(e) => write!(f, "{e}"),
            SessionError::Ffmpeg(e) => write!(f, "{e}"),
            SessionError::Graph(e) => f.write_str(&tf!("cannot build the FFmpeg graph: {1}", e)),
            SessionError::Invalid(issues) => {
                let messages: Vec<&str> = issues.iter().map(|i| i.message.as_str()).collect();
                f.write_str(&tf!("the settings are not valid: {1}", messages.join(" ")))
            }
        }
    }
}

impl std::error::Error for SessionError {}

impl SessionError {
    /// Structured error for JSON replies.
    pub fn to_json(&self) -> Value {
        let mut v = json!({ "error": self.to_string() });
        match self {
            SessionError::Invalid(issues) => v["issues"] = json!(issues),
            SessionError::Ffmpeg(e) => {
                if let Some(h) = e.hint() {
                    v["hint"] = json!(h);
                }
            }
            _ => {}
        }
        v
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanResult {
    pub command_line: String,
    pub args: Vec<String>,
    pub output: String,
    pub expected_duration: Option<f64>,
    pub warnings: Vec<String>,
    pub issues: Vec<Issue>,
    pub graph: Graph,
}

/// A planned job, detached from the session so it can run on another thread.
#[derive(Debug, Clone)]
pub struct Job {
    ffmpeg: Ffmpeg,
    pub plan: PlanResult,
}

impl Job {
    pub fn run(&self, cancel: &AtomicBool, on_progress: &mut dyn FnMut(&Progress)) -> Result<Value, FfmpegError> {
        let report = self.ffmpeg.run(&self.plan.args, self.plan.expected_duration, cancel, on_progress)?;
        let size = std::fs::metadata(&self.plan.output).map(|m| m.len()).ok();
        Ok(json!({
            "output": self.plan.output,
            "size_bytes": size,
            "elapsed_secs": (report.elapsed_secs * 100.0).round() / 100.0,
            "ffmpeg_warnings": report.warnings,
        }))
    }
}

pub struct Session {
    instance: WidgetInstance,
    ffmpeg: Ffmpeg,
    media: Option<MediaInfo>,
    auto_output: Option<String>,
    cancel: Arc<AtomicBool>,
    previews: u32,
}

impl Session {
    pub fn new(logic: Arc<dyn WidgetLogic>, ffmpeg: Ffmpeg) -> Self {
        Self {
            instance: WidgetInstance::new(logic),
            ffmpeg,
            media: None,
            auto_output: None,
            cancel: Arc::new(AtomicBool::new(false)),
            previews: 0,
        }
    }

    pub fn instance(&self) -> &WidgetInstance {
        &self.instance
    }

    pub fn ffmpeg(&self) -> &Ffmpeg {
        &self.ffmpeg
    }

    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    fn input(&self) -> Option<String> {
        self.instance.get("input").and_then(Value::as_str).map(str::to_string)
    }

    /// Probes the input (cached per path).
    pub fn media(&mut self) -> Result<Option<&MediaInfo>, SessionError> {
        let Some(input) = self.input() else { return Ok(None) };
        if self.media.as_ref().map(|m| m.path.as_str()) != Some(input.as_str()) {
            self.media = Some(self.ffmpeg.probe(&input)?);
        }
        Ok(self.media.as_ref())
    }

    /// Applies a state-changing command and keeps the suggested output path current.
    pub fn apply(&mut self, cmd: &Command) -> Result<Vec<String>, SessionError> {
        let mut changed = self.instance.apply(cmd)?;
        let output = self.instance.get("output").and_then(Value::as_str).map(str::to_string);
        let output_is_auto = output.is_none() || output == self.auto_output;
        if output_is_auto && self.instance.manifest().param("output").is_some() {
            let suggestion = self
                .input()
                .and_then(|i| self.instance.logic().default_output(&i, self.instance.state()));
            if suggestion != output {
                self.instance.amend("output", suggestion.clone().map(Value::String).unwrap_or(Value::Null))?;
                if !changed.iter().any(|c| c == "output") {
                    changed.push("output".into());
                }
            }
            self.auto_output = suggestion;
        }
        Ok(changed)
    }

    pub fn validate(&mut self) -> Vec<Issue> {
        let mut issues = Vec::new();
        for p in &self.instance.manifest().params {
            if p.required && self.instance.get(&p.id).is_none() {
                issues.push(Issue::error(Some(&p.id), tf!("{1} is required.", i18n::tr_label(&p.label))));
            }
        }
        let media = match self.media() {
            Ok(m) => m.cloned(),
            Err(e) => {
                issues.push(Issue::error(Some("input"), e.to_string()));
                None
            }
        };
        let input = self.input();
        if let Some(out) = self.instance.get("output").and_then(Value::as_str) {
            let out_path = Path::new(out);
            if input.as_deref().is_some_and(|i| same_file(Path::new(i), out_path)) {
                issues.push(Issue::error(Some("output"), tr("The output must be a different file from the input.")));
            }
            if let Some(dir) = out_path.parent().filter(|d| !d.as_os_str().is_empty()) {
                if !dir.is_dir() {
                    issues.push(Issue::error(Some("output"), tf!("The folder {1} does not exist.", dir.display())));
                }
            }
            if out_path.is_file() {
                issues.push(Issue::info(Some("output"), tr("The output file exists and will be overwritten.")));
            }
        }
        if media.is_some() || input.is_none() {
            issues.extend(self.instance.logic().validate(self.instance.state(), media.as_ref()));
        }
        issues.sort_by_key(|i| i.severity);
        issues
    }

    pub fn plan(&mut self) -> Result<PlanResult, SessionError> {
        let issues = self.validate();
        let errors: Vec<Issue> = issues.iter().filter(|i| i.severity == Severity::Error).cloned().collect();
        if !errors.is_empty() {
            return Err(SessionError::Invalid(errors));
        }
        let input = self.input().ok_or_else(|| WidgetError::MissingArg("input".into()))?;
        let output = self
            .instance
            .get("output")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| WidgetError::MissingArg("output".into()))?;
        let media = self.media()?.cloned().unwrap_or_default();
        let mut pipeline = Pipeline::new(input, media);
        self.instance.logic().build(self.instance.state(), &mut pipeline)?;
        let planned = pipeline.finish(output.clone())?;
        let args = compile(&planned.graph);
        Ok(PlanResult {
            command_line: display_command(&args),
            args,
            output,
            expected_duration: planned.expected_duration,
            warnings: planned.warnings,
            issues,
            graph: planned.graph,
        })
    }

    pub fn prepare(&mut self) -> Result<Job, SessionError> {
        Ok(Job { ffmpeg: self.ffmpeg.clone(), plan: self.plan()? })
    }

    /// Renders a still frame. Defaults to the first time parameter named `start`.
    pub fn preview(&mut self, time: Option<f64>) -> Result<PathBuf, SessionError> {
        let input = self.input().ok_or_else(|| WidgetError::MissingArg("input".into()))?;
        let time = time.or_else(|| {
            let m = self.instance.manifest();
            m.params
                .iter()
                .find(|p| {
                    matches!(p.kind, ParamKind::Time)
                        && ["start", "time"].iter().any(|n| p.id == *n || p.id.ends_with(&format!(".{n}")))
                })
                .and_then(|p| self.instance.get(&p.id))
                .and_then(Value::as_f64)
        });
        let duration = self.media()?.and_then(|m| m.duration);
        let mut t = time.unwrap_or(0.0);
        if let Some(d) = duration {
            t = t.min((d - 0.1).max(0.0));
        }
        let dir = std::env::temp_dir().join("ffmpeg-aui");
        std::fs::create_dir_all(&dir).map_err(FfmpegError::Io)?;
        self.previews += 1;
        let path = dir.join(format!("preview-{}-{}.png", std::process::id(), self.previews % 8));
        self.ffmpeg.extract_frame(&input, t, 640, &path)?;
        Ok(path)
    }

    /// Executes any command and returns a JSON reply.
    pub fn handle(&mut self, cmd: &Command, on_progress: &mut dyn FnMut(&Progress)) -> Result<Value, SessionError> {
        match cmd.action.as_str() {
            "state" => Ok(json!({ "state": self.instance.state() })),
            "describe" => Ok(json!(self.instance.manifest())),
            "tools" => Ok(json!(self.instance.manifest().tools())),
            "probe" => {
                let m = self.media()?.ok_or_else(|| WidgetError::MissingArg("input".into()))?;
                Ok(json!(m))
            }
            "validate" => {
                let issues = self.validate();
                let ok = !issues.iter().any(|i| i.severity == Severity::Error);
                Ok(json!({ "ok": ok, "issues": issues }))
            }
            "plan" => Ok(json!(self.plan()?)),
            "preview" => {
                let time = match cmd.args.get("time") {
                    Some(v) if !v.is_null() => {
                        let spec = aui_core::ParamSpec::new("time", "Time", ParamKind::Time);
                        spec.coerce(v)
                            .map_err(|message| WidgetError::InvalidValue { param: "time".into(), message })?
                            .as_f64()
                    }
                    _ => None,
                };
                Ok(json!({ "image": self.preview(time)? }))
            }
            "execute" => {
                self.cancel.store(false, Ordering::Relaxed);
                let job = self.prepare()?;
                let mut result = job.run(&self.cancel, on_progress)?;
                result["command_line"] = json!(job.plan.command_line);
                Ok(result)
            }
            _ => {
                let changed = self.apply(cmd)?;
                Ok(json!({ "changed": changed, "state": self.instance.state() }))
            }
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}
