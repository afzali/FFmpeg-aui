//! Turns FFmpeg's error output into short, actionable hints.

const RULES: &[(&str, &str)] = &[
    ("No such file or directory", "A file was not found. Check the input path, and that the output folder exists."),
    ("Permission denied", "The output cannot be written. Choose another folder or close programs using the file."),
    ("Invalid data found when processing input", "The input is damaged or is not a media file. Try remuxing it, or a repair tool."),
    ("Unknown encoder", "This FFmpeg build does not include that encoder. Pick another codec."),
    ("Encoder not found", "This FFmpeg build does not include that encoder. Pick another codec."),
    ("Could not find tag for codec", "The codec is not allowed in this container. Change the output extension (e.g. .mkv) or re-encode."),
    ("not currently supported in container", "The codec is not allowed in this container. Change the output extension (e.g. .mkv) or re-encode."),
    ("width not divisible by 2", "The encoder needs even dimensions. Use a width/height that is a multiple of 2 (e.g. -2 in scale)."),
    ("height not divisible by 2", "The encoder needs even dimensions. Use a width/height that is a multiple of 2 (e.g. -2 in scale)."),
    ("Error while opening encoder", "The encoder rejected its settings (dimensions, pixel format, bitrate or sample rate)."),
    ("Unable to choose an output format", "The output has no known extension. Add one such as .mp4, .mkv or .mp3."),
    ("Stream map", "A requested stream does not exist in the input (e.g. no audio track)."),
    ("matches no streams", "A requested stream does not exist in the input (e.g. no audio track)."),
    ("Error parsing", "A filter parameter has an invalid value."),
    ("No space left on device", "The disk is full."),
];

/// Returns a hint (in the interface language) for the first known error pattern in the log.
pub fn explain(log: &[String]) -> Option<String> {
    log.iter().rev().find_map(|line| {
        RULES.iter().find(|(pat, _)| line.contains(pat)).map(|(_, hint)| aui_core::i18n::tr(hint))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hint_has_a_persian_translation() {
        let missing: Vec<&str> = RULES.iter().map(|(_, h)| *h).filter(|h| !aui_core::i18n::has_translation(h)).collect();
        assert!(missing.is_empty(), "untranslated hints: {missing:?}");
    }
}
