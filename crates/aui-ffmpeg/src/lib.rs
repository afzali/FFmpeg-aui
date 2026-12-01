//! The FFmpeg provider. This is the only crate that knows FFmpeg's command line.

mod compile;
mod discover;
mod errors;
pub mod install;
mod probe;
mod run;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub use compile::{compile, display_command, escape_filter_value};
pub use discover::{parse_filter_help, parse_filter_list, FilterInfo, FilterOption, FilterSummary, OptionConstant};
pub use errors::explain;
pub use probe::parse_probe;
pub use run::{Progress, RunReport};

#[derive(Debug, thiserror::Error)]
pub enum FfmpegError {
    #[error("{0} was not found. Run `ffmpeg-aui setup` to download it, install FFmpeg on PATH, or set FFMPEG_AUI_FFMPEG / FFMPEG_AUI_FFPROBE")]
    NotFound(&'static str),
    #[error("{0}")]
    Download(String),
    #[error("system error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not read media: {0}")]
    Probe(String),
    #[error("unexpected FFmpeg output: {0}")]
    Parse(String),
    #[error("FFmpeg failed: {message}")]
    Failed { code: Option<i32>, message: String, hint: Option<String>, log: Vec<String> },
    #[error("cancelled")]
    Cancelled,
}

impl FfmpegError {
    pub fn hint(&self) -> Option<&str> {
        match self {
            FfmpegError::Failed { hint, .. } => hint.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Ffmpeg {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

impl Ffmpeg {
    /// Finds `ffmpeg` and `ffprobe`: environment overrides, then a build installed by
    /// ffmpeg-aui (`ffmpeg-aui setup`), then PATH.
    pub fn locate() -> Result<Self, FfmpegError> {
        if env_path("FFMPEG_AUI_FFMPEG").is_none() {
            if let Some(managed) = install::managed() {
                return Ok(managed);
            }
        }
        let ffmpeg = env_path("FFMPEG_AUI_FFMPEG").or_else(|| which("ffmpeg")).ok_or(FfmpegError::NotFound("ffmpeg"))?;
        let ffprobe = env_path("FFMPEG_AUI_FFPROBE")
            .or_else(|| ffmpeg.parent().map(|d| d.join(exe("ffprobe"))).filter(|p| p.is_file()))
            .or_else(|| which("ffprobe"))
            .ok_or(FfmpegError::NotFound("ffprobe"))?;
        Ok(Self { ffmpeg, ffprobe })
    }

    pub(crate) fn cmd(&self, program: &Path) -> Command {
        let mut c = Command::new(program);
        c.stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        c
    }

    /// Runs a short FFmpeg command and returns stdout. `strict` treats a non-zero exit as an error.
    pub(crate) fn capture(&self, args: &[&str], strict: bool) -> Result<String, FfmpegError> {
        let out = self.cmd(&self.ffmpeg).args(args).output()?;
        if strict && !out.status.success() {
            let log: Vec<String> = String::from_utf8_lossy(&out.stderr).lines().map(str::to_string).collect();
            return Err(FfmpegError::Failed {
                code: out.status.code(),
                message: log.last().cloned().unwrap_or_default(),
                hint: explain(&log),
                log,
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn version(&self) -> Result<String, FfmpegError> {
        let out = self.capture(&["-hide_banner", "-version"], true)?;
        Ok(out.lines().next().unwrap_or_default().to_string())
    }

    /// Filters available in the installed build.
    pub fn list_filters(&self) -> Result<Vec<FilterSummary>, FfmpegError> {
        Ok(parse_filter_list(&self.capture(&["-hide_banner", "-filters"], true)?))
    }

    /// Options of one filter, parsed from `ffmpeg -h filter=NAME`.
    pub fn filter_info(&self, name: &str) -> Result<FilterInfo, FfmpegError> {
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(FfmpegError::Parse(format!("invalid filter name `{name}`")));
        }
        let summary = self
            .list_filters()?
            .into_iter()
            .find(|f| f.name == name)
            .ok_or_else(|| FfmpegError::Parse(format!("this FFmpeg build has no filter named `{name}`")))?;
        // `-h` exits non-zero on some builds even when it prints help.
        let help = self.capture(&["-hide_banner", "-h", &format!("filter={name}")], false)?;
        let mut info = parse_filter_help(name, &help);
        info.io = summary.io;
        if info.description.is_empty() {
            info.description = summary.description;
        }
        Ok(info)
    }

    /// Writes one frame at `time` as a PNG scaled to `width` pixels.
    pub fn extract_frame(&self, input: &str, time: f64, width: u32, out: &Path) -> Result<(), FfmpegError> {
        let t = aui_core::time::format_seconds_arg(time);
        let scale = format!("scale={width}:-2");
        let out_s = out.to_string_lossy();
        let args = [
            "-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-ss", &t, "-i", input, "-frames:v", "1", "-vf",
            &scale, "-update", "1", &out_s,
        ];
        let output = self.cmd(&self.ffmpeg).args(args).output()?;
        if !output.status.success() || !out.is_file() {
            let log: Vec<String> = String::from_utf8_lossy(&output.stderr).lines().map(str::to_string).collect();
            return Err(FfmpegError::Failed {
                code: output.status.code(),
                message: log.last().cloned().unwrap_or_else(|| "no frame at this time".into()),
                hint: explain(&log),
                log,
            });
        }
        Ok(())
    }
}

pub(crate) fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_file())
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(exe(name))).find(|p| p.is_file())
}
