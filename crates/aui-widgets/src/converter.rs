//! Format Converter — change the container, copying streams whenever the target allows it.

use aui_core::graph::StreamKind;
use aui_core::manifest::{Layout, Manifest, ViewSpec};
use aui_core::param::{MediaKind, ParamSpec};
use aui_core::runtime::{derive_output, get_str, Command, Issue, State, WidgetError, WidgetLogic};
use aui_core::{MediaInfo, Pipeline};

use aui_core::i18n::tr;
use aui_core::tf;
use crate::common::{ext_of, input_param, output_param, with_ext};

pub struct Converter {
    manifest: Manifest,
}

const CONTAINERS: &[(&str, &str)] = &[
    ("mp4", "MP4"),
    ("mkv", "Matroska (MKV)"),
    ("mov", "QuickTime (MOV)"),
    ("webm", "WebM"),
    ("avi", "AVI"),
    ("ts", "MPEG-TS"),
];

/// Whether `codec` can be stream-copied into `container`.
pub fn compatible(container: &str, codec: &str) -> bool {
    match container {
        "mkv" => true,
        "mp4" | "m4v" => matches!(codec, "h264" | "hevc" | "av1" | "mpeg4" | "vp9" | "aac" | "mp3" | "ac3" | "eac3" | "alac" | "opus" | "flac"),
        "mov" => matches!(
            codec,
            "h264" | "hevc" | "av1" | "mpeg4" | "prores" | "mjpeg" | "aac" | "mp3" | "ac3" | "eac3" | "alac" | "pcm_s16le" | "pcm_s24le"
        ),
        "webm" => matches!(codec, "vp8" | "vp9" | "av1" | "opus" | "vorbis"),
        "avi" => matches!(codec, "mpeg4" | "h264" | "mjpeg" | "msmpeg4v3" | "mp3" | "ac3" | "pcm_s16le"),
        "ts" => matches!(codec, "h264" | "hevc" | "mpeg2video" | "aac" | "mp3" | "ac3" | "eac3" | "mp2"),
        _ => false,
    }
}

impl Converter {
    pub const ID: &'static str = "media.format.converter";

    pub fn new() -> Self {
        let params = vec![
            input_param(MediaKind::Any),
            output_param(MediaKind::Any),
            ParamSpec::choice("format", "Format", CONTAINERS).default_value("mp4"),
            ParamSpec::choice(
                "mode",
                "Method",
                &[
                    ("smart", "Smart (copy when possible)"),
                    ("remux", "Remux only (never re-encode)"),
                    ("reencode", "Always re-encode"),
                ],
            )
            .describe("Copying is lossless and fast; re-encoding is needed when the format does not support a codec")
            .default_value("smart")
            .advanced(),
        ];
        let layout = |advanced: bool| {
            let mut settings = vec![Layout::param("format")];
            if advanced {
                settings.push(Layout::param("mode"));
            }
            Layout::column(vec![
                Layout::group("Files", Layout::params(&["input", "output"])),
                Layout::row(settings),
                Layout::Controls,
            ])
        };
        Self {
            manifest: Manifest {
                id: Self::ID.into(),
                name: "Format Converter".into(),
                version: "0.1.0".into(),
                category: "conversion".into(),
                description: "Convert a file to another container (MP4, MKV, MOV, WebM, AVI, TS). Streams are copied \
                              when the new format supports them, otherwise re-encoded."
                    .into(),
                capabilities: vec!["media.remux".into(), "media.convert".into()],
                inspired_by: None,
                params,
                actions: vec![],
                views: vec![ViewSpec::new("simple", "Simple", layout(false)), ViewSpec::new("advanced", "Advanced", layout(true))],
            },
        }
    }
}

impl Default for Converter {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetLogic for Converter {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn validate(&self, state: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let mut issues = Vec::new();
        let format = get_str(state, "format").unwrap_or("mp4");
        if let Some(out) = get_str(state, "output") {
            if ext_of(out).as_deref() != Some(format) {
                issues.push(
                    Issue::warning(Some("output"), tf!("The output extension does not match the format (.{1}).", format))
                        .with_fix(&tf!("Save as .{1}", format), Command::set("output", with_ext(out, format))),
                );
            }
        }
        if let Some(m) = media {
            let blocked: Vec<String> = [m.main_video(), m.main_audio()]
                .into_iter()
                .flatten()
                .filter_map(|s| s.codec.clone())
                .filter(|c| !compatible(format, c))
                .collect();
            if !blocked.is_empty() {
                let list = blocked.join(", ");
                if get_str(state, "mode") == Some("remux") {
                    issues.push(
                        Issue::error(Some("mode"), tf!("{1} cannot be stored in .{2} without re-encoding.", list, format))
                            .with_fix(&tr("Re-encode only what is needed"), Command::set("mode", "smart")),
                    );
                } else {
                    issues.push(Issue::info(Some("format"), tf!("{1} will be re-encoded for .{2}.", list, format)));
                }
            }
            if m.count(StreamKind::Subtitle) > 0 {
                issues.push(Issue::info(None, tr("Subtitles are not carried over by this widget.")));
            }
        }
        issues
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        let format = get_str(state, "format").unwrap_or("mp4").to_string();
        let mode = get_str(state, "mode").unwrap_or("smart");
        let codecs = [
            (StreamKind::Video, p.media.main_video().and_then(|s| s.codec.clone())),
            (StreamKind::Audio, p.media.main_audio().and_then(|s| s.codec.clone())),
        ];
        for (kind, codec) in codecs {
            let Some(codec) = codec else { continue };
            match mode {
                "reencode" => {}
                "remux" => p.request_copy(kind),
                _ if compatible(&format, &codec) => p.request_copy(kind),
                _ => {}
            }
        }
        if matches!(format.as_str(), "mp4" | "mov") {
            p.output_option("movflags", "+faststart");
        }
        Ok(())
    }

    fn default_output(&self, input: &str, state: &State) -> Option<String> {
        let format = get_str(state, "format").unwrap_or("mp4");
        let suffix = if ext_of(input).as_deref() == Some(format) { "-converted" } else { "" };
        Some(derive_output(input, suffix, Some(format)))
    }
}
