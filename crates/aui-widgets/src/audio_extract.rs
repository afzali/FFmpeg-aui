//! Audio Extractor — save the audio track of a file.

use aui_core::graph::StreamKind;
use aui_core::manifest::{Layout, Manifest, ViewSpec};
use aui_core::param::{MediaKind, ParamSpec};
use aui_core::runtime::{derive_output, get_str, Command, Issue, State, WidgetError, WidgetLogic};
use aui_core::{MediaInfo, Pipeline};

use aui_core::i18n::tr;
use aui_core::tf;
use crate::common::{ext_of, input_param, output_param, with_ext};

pub struct AudioExtractor {
    manifest: Manifest,
}

/// (value, label, extension, encoder; None = stream copy, bitrate applies)
const FORMATS: &[(&str, &str, &str, Option<&str>, bool)] = &[
    ("mp3", "MP3", "mp3", Some("libmp3lame"), true),
    ("aac", "AAC (.m4a)", "m4a", Some("aac"), true),
    ("opus", "Opus", "opus", Some("libopus"), true),
    ("flac", "FLAC (lossless)", "flac", Some("flac"), false),
    ("wav", "WAV (uncompressed)", "wav", Some("pcm_s16le"), false),
    ("copy", "Original codec (no re-encode)", "mka", None, false),
];

/// Container extension for stream-copying an audio codec.
fn copy_ext(codec: &str) -> &'static str {
    match codec {
        "aac" | "alac" => "m4a",
        "mp3" => "mp3",
        "opus" => "opus",
        "vorbis" => "ogg",
        "flac" => "flac",
        "ac3" => "ac3",
        _ => "mka",
    }
}

impl AudioExtractor {
    pub const ID: &'static str = "media.audio.extractor";

    pub fn new() -> Self {
        let formats: Vec<(&str, &str)> = FORMATS.iter().map(|f| (f.0, f.1)).collect();
        let params = vec![
            input_param(MediaKind::Any),
            output_param(MediaKind::Audio),
            ParamSpec::choice("format", "Format", &formats).default_value("mp3"),
            ParamSpec::choice("bitrate", "Bitrate", &[("96k", "96 kbps"), ("128k", "128 kbps"), ("192k", "192 kbps"), ("256k", "256 kbps"), ("320k", "320 kbps")])
                .describe("Used by MP3, AAC and Opus")
                .default_value("192k")
                .advanced(),
        ];
        let layout = |advanced: bool| {
            let mut settings = vec![Layout::param("format")];
            if advanced {
                settings.push(Layout::param("bitrate"));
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
                name: "Audio Extractor".into(),
                version: "0.1.0".into(),
                category: "audio".into(),
                description: "Save the audio of a video (or audio) file as MP3, AAC, Opus, FLAC, WAV, or without re-encoding.".into(),
                capabilities: vec!["audio.extract".into(), "audio.encode".into()],
                inspired_by: None,
                params,
                actions: vec![],
                views: vec![ViewSpec::new("simple", "Simple", layout(false)), ViewSpec::new("advanced", "Advanced", layout(true))],
            },
        }
    }
}

impl Default for AudioExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetLogic for AudioExtractor {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn validate(&self, state: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let mut issues = Vec::new();
        let format = get_str(state, "format").unwrap_or("mp3");
        let audio = media.and_then(|m| m.main_audio());
        if media.is_some() && audio.is_none() {
            issues.push(Issue::error(Some("input"), tr("The input has no audio stream.")));
        }
        let expected = match format {
            "copy" => audio.and_then(|a| a.codec.as_deref()).map(copy_ext),
            f => FORMATS.iter().find(|x| x.0 == f).map(|x| x.2),
        };
        if let (Some(out), Some(ext)) = (get_str(state, "output"), expected) {
            if ext_of(out).as_deref() != Some(ext) && !(format == "copy" && ext_of(out).as_deref() == Some("mka")) {
                issues.push(
                    Issue::warning(Some("output"), tf!("The output extension does not match the format; .{1} is expected.", ext))
                        .with_fix(&tf!("Save as .{1}", ext), Command::set("output", with_ext(out, ext))),
                );
            }
        }
        issues
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        if !p.has(StreamKind::Audio) {
            return Err(WidgetError::Plan(tr("the input has no audio stream")));
        }
        p.drop_stream(StreamKind::Video);
        let format = get_str(state, "format").unwrap_or("mp3");
        let bitrate = get_str(state, "bitrate").unwrap_or("192k").to_string();
        match FORMATS.iter().find(|f| f.0 == format) {
            Some((_, _, _, Some(encoder), uses_bitrate)) => {
                let options = if *uses_bitrate { vec![("b".to_string(), bitrate)] } else { vec![] };
                p.set_encoder(StreamKind::Audio, encoder, options);
            }
            _ => p.request_copy(StreamKind::Audio),
        }
        Ok(())
    }

    fn default_output(&self, input: &str, state: &State) -> Option<String> {
        let format = get_str(state, "format").unwrap_or("mp3");
        let ext = FORMATS.iter().find(|f| f.0 == format).map(|f| f.2).unwrap_or("mka");
        Some(derive_output(input, "", Some(ext)))
    }
}
