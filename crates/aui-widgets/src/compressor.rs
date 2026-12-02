//! Compressor — make a video smaller. Interaction pattern: HandBrake presets.

use aui_core::graph::{FilterArg, StreamKind};
use aui_core::manifest::{Layout, Manifest, ViewSpec};
use aui_core::param::{MediaKind, ParamKind, ParamSpec};
use aui_core::runtime::{derive_output, get_f64, get_str, Command, Issue, State, WidgetError, WidgetLogic};
use aui_core::{MediaInfo, Pipeline};

use aui_core::i18n::tr;
use aui_core::tf;
use crate::common::{ext_of, input_param, is_mp4_family, output_param, with_ext};

pub struct Compressor {
    manifest: Manifest,
}

const QUALITY: &[(&str, &str, i64)] = &[
    ("high", "High quality", 18),
    ("balanced", "Balanced", 23),
    ("small", "Small file", 28),
    ("tiny", "Smallest file", 32),
];

const PRESETS: &[(&str, &str)] = &[
    ("ultrafast", "Ultrafast"),
    ("veryfast", "Very fast"),
    ("faster", "Faster"),
    ("fast", "Fast"),
    ("medium", "Medium"),
    ("slow", "Slow (smaller)"),
    ("veryslow", "Very slow (smallest)"),
];

impl Compressor {
    pub const ID: &'static str = "media.video.compressor";

    pub fn new() -> Self {
        let quality: Vec<(&str, &str)> = QUALITY.iter().map(|(v, l, _)| (*v, *l)).collect();
        let params = vec![
            input_param(MediaKind::Video),
            output_param(MediaKind::Video),
            ParamSpec::choice("quality", "Quality", &quality)
                .describe("Trade-off between visual quality and file size")
                .default_value("balanced"),
            ParamSpec::choice(
                "resolution",
                "Resolution",
                &[
                    ("original", "Original"),
                    ("2160", "4K (2160p)"),
                    ("1440", "1440p"),
                    ("1080", "1080p"),
                    ("720", "720p"),
                    ("480", "480p"),
                    ("360", "360p"),
                ],
            )
            .describe("Maximum height; the video is only ever scaled down")
            .default_value("original"),
            ParamSpec::choice("codec", "Video codec", &[("h264", "H.264 (plays everywhere)"), ("h265", "H.265 / HEVC (smaller)")])
                .default_value("h264")
                .advanced(),
            ParamSpec::new("crf", "CRF", ParamKind::Integer { min: Some(0), max: Some(51) })
                .describe("Constant rate factor; overrides Quality. Lower is better quality and bigger")
                .advanced(),
            ParamSpec::choice("preset", "Encoder speed", PRESETS)
                .describe("Slower presets give smaller files at the same quality")
                .default_value("medium")
                .advanced(),
            ParamSpec::choice(
                "audio",
                "Audio",
                &[("64k", "AAC 64 kbps"), ("96k", "AAC 96 kbps"), ("128k", "AAC 128 kbps"), ("192k", "AAC 192 kbps"), ("copy", "Keep original")],
            )
            .default_value("128k")
            .advanced(),
        ];
        let files = Layout::group("Files", Layout::params(&["input", "output"]));
        let simple = Layout::column(vec![
            files.clone(),
            Layout::Preview,
            Layout::row(Layout::params(&["quality", "resolution"])),
            Layout::Controls,
        ]);
        let advanced = Layout::column(vec![
            files,
            Layout::Preview,
            Layout::row(Layout::params(&["quality", "resolution"])),
            Layout::group("Video", Layout::params(&["codec", "crf", "preset"])),
            Layout::group("Audio", Layout::params(&["audio"])),
            Layout::Controls,
        ]);
        Self {
            manifest: Manifest {
                id: Self::ID.into(),
                name: "Compressor".into(),
                version: "0.1.0".into(),
                category: "conversion".into(),
                description: "Make a video smaller by re-encoding it with H.264/H.265 and optionally lowering its resolution.".into(),
                capabilities: vec!["video.encode".into(), "video.scale".into(), "audio.encode".into()],
                inspired_by: Some("HandBrake".into()),
                params,
                actions: vec![],
                views: vec![ViewSpec::new("simple", "Simple", simple), ViewSpec::new("advanced", "Advanced", advanced)],
            },
        }
    }

    fn crf(state: &State) -> i64 {
        if let Some(crf) = get_f64(state, "crf") {
            return crf as i64;
        }
        let q = get_str(state, "quality").unwrap_or("balanced");
        QUALITY.iter().find(|(v, _, _)| *v == q).map(|(_, _, c)| *c).unwrap_or(23)
    }
}

impl Default for Compressor {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetLogic for Compressor {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn validate(&self, state: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let mut issues = Vec::new();
        if let Some(m) = media {
            match m.main_video() {
                None => issues.push(Issue::error(Some("input"), tr("The input has no video stream."))),
                Some(v) => {
                    let target = get_str(state, "resolution").and_then(|r| r.parse::<u32>().ok());
                    if let (Some(t), Some(h)) = (target, v.height) {
                        if h <= t {
                            issues.push(Issue::info(Some("resolution"), tf!("The video is already {1}p; it will not be scaled.", h)));
                        }
                    }
                }
            }
        }
        if let Some(out) = get_str(state, "output") {
            if !matches!(ext_of(out).as_deref(), Some("mp4" | "mkv" | "mov" | "m4v")) {
                issues.push(
                    Issue::warning(Some("output"), tr("Use .mp4, .mkv or .mov for H.264/H.265 video."))
                        .with_fix(&tr("Save as .mp4"), Command::set("output", with_ext(out, "mp4"))),
                );
            }
        }
        issues
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        let target = get_str(state, "resolution").and_then(|r| r.parse::<u32>().ok());
        let source_h = p.media.main_video().and_then(|v| v.height);
        if let (Some(t), Some(h)) = (target, source_h) {
            if h > t {
                p.video_filter("scale", vec![FilterArg::pos(-2), FilterArg::pos(t)])?;
            }
        }
        let output = get_str(state, "output").unwrap_or_default();
        let preset = get_str(state, "preset").unwrap_or("medium").to_string();
        let mut options = vec![
            ("crf".to_string(), Self::crf(state).to_string()),
            ("preset".to_string(), preset),
            ("pix_fmt".to_string(), "yuv420p".to_string()),
        ];
        let encoder = if get_str(state, "codec") == Some("h265") {
            if is_mp4_family(output) {
                options.push(("tag".into(), "hvc1".into()));
            }
            "libx265"
        } else {
            "libx264"
        };
        p.set_encoder(StreamKind::Video, encoder, options);
        match get_str(state, "audio").unwrap_or("128k") {
            "copy" => p.request_copy(StreamKind::Audio),
            bitrate => {
                if p.has(StreamKind::Audio) {
                    p.set_encoder(StreamKind::Audio, "aac", vec![("b".into(), bitrate.into())]);
                }
            }
        }
        if is_mp4_family(output) {
            p.output_option("movflags", "+faststart");
        }
        Ok(())
    }

    fn default_output(&self, input: &str, _: &State) -> Option<String> {
        Some(derive_output(input, "-small", Some("mp4")))
    }
}
