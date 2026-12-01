//! Finds widgets: native ones, composites saved as JSON, and filters generated on demand.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aui_core::runtime::WidgetLogic;
use aui_ffmpeg::Ffmpeg;
use serde::Serialize;

use crate::audio_extract::AudioExtractor;
use crate::basics;
use crate::intent::ToolRef;
use crate::composite::{Composite, CompositeSpec};
use crate::compressor::Compressor;
use crate::converter::Converter;
use crate::cutter::VideoCutter;
use crate::generated::GeneratedFilter;

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("no widget named `{0}`. Run `ffmpeg-aui widgets` to see the list, or use filter.<name> for any FFmpeg filter")]
    NotFound(String),
    #[error("could not read {path}: {message}")]
    File { path: String, message: String },
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Ffmpeg(#[from] aui_ffmpeg::FfmpegError),
}

#[derive(Debug, Clone, Serialize)]
pub struct WidgetSummary {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub category: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inspired_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

pub struct Registry {
    natives: Vec<Arc<dyn WidgetLogic>>,
    ffmpeg: Option<Ffmpeg>,
    dirs: Vec<PathBuf>,
}

const MAX_DEPTH: usize = 4;

impl Registry {
    pub fn new(ffmpeg: Option<Ffmpeg>) -> Self {
        let natives: Vec<Arc<dyn WidgetLogic>> = vec![
            Arc::new(VideoCutter::new()),
            Arc::new(Compressor::new()),
            Arc::new(AudioExtractor::new()),
            Arc::new(Converter::new()),
            Arc::new(basics::FrameGrabber::new()),
            Arc::new(basics::GifMaker::new()),
            Arc::new(basics::Rotate::new()),
            Arc::new(basics::Speed::new()),
            Arc::new(basics::Loudness::new()),
            Arc::new(basics::Mute::new()),
        ];
        let mut dirs = vec![PathBuf::from("widgets")];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(d) = exe.parent() {
                dirs.push(d.join("widgets"));
            }
        }
        if let Some(d) = user_dir() {
            dirs.push(d);
        }
        Self { natives, ffmpeg, dirs }
    }

    /// Directory where users' saved widgets live.
    pub fn user_widget_dir(&self) -> Option<PathBuf> {
        user_dir()
    }

    /// ffmpeg-aui's settings folder (recipes, preferences).
    pub fn config_dir() -> Option<PathBuf> {
        user_dir().and_then(|d| d.parent().map(PathBuf::from))
    }

    pub fn load_tool(&self, tool: &ToolRef) -> Result<Arc<dyn WidgetLogic>, RegistryError> {
        match tool {
            ToolRef::Widget { id } => self.load(id),
            ToolRef::Composite { spec } => self.load_composite(spec, 0),
        }
    }

    pub fn list(&self) -> Vec<WidgetSummary> {
        let mut out: Vec<WidgetSummary> = self
            .natives
            .iter()
            .map(|w| {
                let m = w.manifest();
                WidgetSummary {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    kind: "native",
                    category: m.category.clone(),
                    description: m.description.clone(),
                    inspired_by: m.inspired_by.clone(),
                    path: None,
                }
            })
            .collect();
        for (path, spec) in self.composite_files() {
            if out.iter().any(|w| w.id == spec.id) {
                continue;
            }
            out.push(WidgetSummary {
                id: spec.id,
                name: spec.name,
                kind: "composite",
                category: "composite".into(),
                description: spec.description,
                inspired_by: None,
                path: Some(path.display().to_string()),
            });
        }
        out
    }

    fn composite_files(&self) -> Vec<(PathBuf, CompositeSpec)> {
        let mut out = Vec::new();
        for dir in &self.dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(spec) = read_spec(&path) {
                    out.push((path, spec));
                }
            }
        }
        out
    }

    /// Loads a widget by id, by composite file path, or as `filter.<name>`.
    pub fn load(&self, reference: &str) -> Result<Arc<dyn WidgetLogic>, RegistryError> {
        self.load_depth(reference, 0)
    }

    fn load_depth(&self, reference: &str, depth: usize) -> Result<Arc<dyn WidgetLogic>, RegistryError> {
        if depth > MAX_DEPTH {
            return Err(RegistryError::Invalid(format!("composite widgets are nested more than {MAX_DEPTH} levels deep")));
        }
        if let Some(w) = self.natives.iter().find(|w| w.manifest().id == reference) {
            return Ok(Arc::clone(w));
        }
        let as_path = Path::new(reference);
        if reference.ends_with(".json") && as_path.is_file() {
            return self.load_composite(&read_spec(as_path)?, depth);
        }
        if let Some(name) = reference.strip_prefix("filter.") {
            let ff = self.ffmpeg.as_ref().ok_or(aui_ffmpeg::FfmpegError::NotFound("ffmpeg"))?;
            let info = ff.filter_info(name)?;
            return Ok(Arc::new(GeneratedFilter::from_info(&info).map_err(RegistryError::Invalid)?));
        }
        if let Some((_, spec)) = self
            .composite_files()
            .into_iter()
            .find(|(p, s)| s.id == reference || p.file_stem().and_then(|x| x.to_str()) == Some(reference))
        {
            return self.load_composite(&spec, depth);
        }
        Err(RegistryError::NotFound(reference.into()))
    }

    pub fn load_composite(&self, spec: &CompositeSpec, depth: usize) -> Result<Arc<dyn WidgetLogic>, RegistryError> {
        let children = spec
            .steps
            .iter()
            .map(|s| self.load_depth(&s.widget, depth + 1))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Arc::new(Composite::new(spec, children).map_err(RegistryError::Invalid)?))
    }
}

fn read_spec(path: &Path) -> Result<CompositeSpec, RegistryError> {
    let err = |message: String| RegistryError::File { path: path.display().to_string(), message };
    let text = std::fs::read_to_string(path).map_err(|e| err(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| err(e.to_string()))
}

fn user_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }?;
    Some(base.join("ffmpeg-aui").join("widgets"))
}
