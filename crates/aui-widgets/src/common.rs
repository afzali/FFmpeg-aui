//! Helpers shared by widgets.

use std::path::Path;

use aui_core::param::{MediaKind, ParamKind, ParamSpec};

pub fn input_param(media: MediaKind) -> ParamSpec {
    ParamSpec::new("input", "Input file", ParamKind::InputFile { media }).describe("Source media file").required()
}

pub fn output_param(media: MediaKind) -> ParamSpec {
    ParamSpec::new("output", "Output file", ParamKind::OutputFile { media })
        .describe("Where to write the result; suggested automatically from the input")
        .required()
}

/// Lower-case extension of a path, without the dot.
pub fn ext_of(path: &str) -> Option<String> {
    Path::new(path).extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase())
}

pub fn with_ext(path: &str, ext: &str) -> String {
    Path::new(path).with_extension(ext).to_string_lossy().into_owned()
}

pub fn is_mp4_family(path: &str) -> bool {
    matches!(ext_of(path).as_deref(), Some("mp4" | "m4v" | "mov" | "m4a"))
}
