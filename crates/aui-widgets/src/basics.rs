//! Everyday FFmpeg jobs: save a frame, make a GIF, rotate or flip, change speed,
//! even out loudness and remove the sound.

use aui_core::graph::{FilterArg, Source, StreamKind};
use aui_core::manifest::{Layout, Manifest, ViewSpec};
use aui_core::param::{MediaKind, ParamKind, ParamSpec};
use aui_core::runtime::{derive_output, get_bool, get_f64, get_str, Command, Issue, State, WidgetError, WidgetLogic};
use aui_core::time::format_seconds_arg;
use aui_core::{MediaInfo, Pipeline};

use aui_core::i18n::tr;
use aui_core::tf;
use crate::common::{ext_of, input_param, output_param, with_ext};

fn manifest(id: &str, name: &str, category: &str, description: &str, caps: &[&str], params: Vec<ParamSpec>, simple: Layout, advanced: Option<Layout>) -> Manifest {
    let mut views = vec![ViewSpec::new("simple", "Simple", simple.clone())];
    views.push(ViewSpec::new("advanced", "Advanced", advanced.unwrap_or(simple)));
    Manifest {
        id: id.into(),
        name: name.into(),
        version: "0.1.0".into(),
        category: category.into(),
        description: description.into(),
        capabilities: caps.iter().map(|c| c.to_string()).collect(),
        inspired_by: None,
        params,
        actions: vec![],
        views,
    }
}

fn files() -> Layout {
    Layout::group("Files", Layout::params(&["input", "output"]))
}

fn needs_video(media: Option<&MediaInfo>) -> Option<Issue> {
    media
        .filter(|m| m.main_video().is_none())
        .map(|_| Issue::error(Some("input"), tr("The input has no video stream.")))
}

fn h264(p: &mut Pipeline, crf: u32) {
    p.set_encoder(
        StreamKind::Video,
        "libx264",
        vec![("crf".into(), crf.to_string()), ("preset".into(), "medium".into()), ("pix_fmt".into(), "yuv420p".into())],
    );
}

// ---------------------------------------------------------------- frame

pub struct FrameGrabber {
    manifest: Manifest,
}

impl FrameGrabber {
    pub const ID: &'static str = "media.image.frame";

    pub fn new() -> Self {
        let params = vec![
            input_param(MediaKind::Video),
            output_param(MediaKind::Image),
            ParamSpec::new("time", "Moment", ParamKind::Time).describe("The frame to save").default_value(0.0),
            ParamSpec::choice("format", "Format", &[("png", "PNG (lossless)"), ("jpg", "JPEG (smaller)")]).default_value("png"),
            ParamSpec::choice("width", "Size", &[("original", "Original"), ("1920", "1920 wide"), ("1280", "1280 wide"), ("640", "640 wide")])
                .default_value("original")
                .advanced(),
        ];
        let simple = Layout::column(vec![files(), Layout::Preview, Layout::param("time"), Layout::param("format"), Layout::Controls]);
        let advanced = Layout::column(vec![
            files(),
            Layout::Preview,
            Layout::param("time"),
            Layout::row(Layout::params(&["format", "width"])),
            Layout::Controls,
        ]);
        Self {
            manifest: manifest(
                Self::ID,
                "Save a frame",
                "image",
                "Save one moment of a video as a full-quality picture.",
                &["video.frame", "image.encode"],
                params,
                simple,
                Some(advanced),
            ),
        }
    }
}

impl Default for FrameGrabber {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetLogic for FrameGrabber {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn validate(&self, state: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let mut issues: Vec<Issue> = needs_video(media).into_iter().collect();
        if let (Some(t), Some(d)) = (get_f64(state, "time"), media.and_then(|m| m.duration)) {
            if t >= d {
                issues.push(Issue::error(Some("time"), tf!("The video is only {1}s long.", format!("{d:.2}"))).with_fix(&tr("Use the first frame"), Command::set("time", 0.0)));
            }
        }
        let format = get_str(state, "format").unwrap_or("png");
        if let Some(out) = get_str(state, "output") {
            let want = if format == "jpg" { "jpg" } else { "png" };
            if !matches!((ext_of(out).as_deref(), want), (Some("jpg" | "jpeg"), "jpg") | (Some("png"), "png")) {
                issues.push(Issue::warning(Some("output"), tf!("Save it as .{1}.", want)).with_fix(&tf!("Use .{1}", want), Command::set("output", with_ext(out, want))));
            }
        }
        issues
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        p.input().seek = Some(get_f64(state, "time").unwrap_or(0.0));
        p.drop_stream(StreamKind::Audio);
        if let Some(w) = get_str(state, "width").and_then(|w| w.parse::<u32>().ok()) {
            p.video_filter("scale", vec![FilterArg::pos(w), FilterArg::pos(-2)])?;
        }
        if get_str(state, "format") == Some("jpg") {
            p.set_encoder(StreamKind::Video, "mjpeg", vec![("q".into(), "2".into())]);
        }
        p.output_option("frames:v", "1");
        p.output_option("update", "1");
        p.expected_duration = None;
        Ok(())
    }

    fn default_output(&self, input: &str, state: &State) -> Option<String> {
        let ext = if get_str(state, "format") == Some("jpg") { "jpg" } else { "png" };
        Some(derive_output(input, "-frame", Some(ext)))
    }
}

// ---------------------------------------------------------------- gif

pub struct GifMaker {
    manifest: Manifest,
}

impl GifMaker {
    pub const ID: &'static str = "media.image.gif";

    pub fn new() -> Self {
        let params = vec![
            input_param(MediaKind::Video),
            output_param(MediaKind::Image),
            ParamSpec::new("start", "Start", ParamKind::Time).default_value(0.0),
            ParamSpec::new("end", "End", ParamKind::Time).describe("Keep GIFs short: a few seconds").default_value(5.0),
            ParamSpec::choice("width", "Width", &[("320", "320 px"), ("480", "480 px"), ("640", "640 px"), ("800", "800 px")]).default_value("480"),
            ParamSpec::choice("fps", "Smoothness", &[("10", "10 fps"), ("15", "15 fps"), ("24", "24 fps")]).default_value("15"),
            ParamSpec::new("loop", "Loop forever", ParamKind::Bool).default_value(true).advanced(),
        ];
        let head = vec![files(), Layout::Preview, Layout::Timeline { start: "start".into(), end: "end".into() }];
        let simple = Layout::column(head.iter().cloned().chain([Layout::row(Layout::params(&["width", "fps"])), Layout::Controls]).collect());
        let advanced = Layout::column(
            head.into_iter()
                .chain([Layout::row(Layout::params(&["start", "end"])), Layout::row(Layout::params(&["width", "fps"])), Layout::param("loop"), Layout::Controls])
                .collect(),
        );
        Self {
            manifest: manifest(
                Self::ID,
                "Make a GIF",
                "image",
                "Turn a few seconds of video into a looping GIF with a tuned color palette.",
                &["video.gif", "video.palette"],
                params,
                simple,
                Some(advanced),
            ),
        }
    }
}

impl Default for GifMaker {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetLogic for GifMaker {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn validate(&self, state: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let mut issues: Vec<Issue> = needs_video(media).into_iter().collect();
        let start = get_f64(state, "start").unwrap_or(0.0);
        let end = get_f64(state, "end").unwrap_or(start + 5.0);
        if end <= start {
            issues.push(Issue::error(Some("end"), tr("End must be after Start.")).with_fix(&tr("Make it 5 seconds"), Command::set("end", start + 5.0)));
        } else if end - start > 15.0 {
            issues.push(Issue::warning(Some("end"), tr("GIFs longer than 15 seconds get very large.")).with_fix(&tr("Keep 5 seconds"), Command::set("end", start + 5.0)));
        }
        if let Some(out) = get_str(state, "output") {
            if ext_of(out).as_deref() != Some("gif") {
                issues.push(Issue::warning(Some("output"), tr("Save it as .gif.")).with_fix(&tr("Use .gif"), Command::set("output", with_ext(out, "gif"))));
            }
        }
        issues
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        let start = get_f64(state, "start").unwrap_or(0.0);
        let end = get_f64(state, "end").unwrap_or(start + 5.0);
        let length = (end - start).max(0.1);
        if start > 0.0 {
            p.input().seek = Some(start);
        }
        p.input().options.push(("t".into(), format_seconds_arg(length)));
        p.expected_duration = Some(length);
        p.drop_stream(StreamKind::Audio);
        let fps = get_str(state, "fps").unwrap_or("15").to_string();
        let width = get_str(state, "width").unwrap_or("480").to_string();
        p.map_stream(StreamKind::Video, |g, src| {
            let v = |n: Vec<Source>| n.into_iter().next().expect("one pad");
            let s = v(g.add_filter("fps", vec![FilterArg::pos(&fps)], vec![src], vec![StreamKind::Video]));
            let s = v(g.add_filter(
                "scale",
                vec![FilterArg::pos(&width), FilterArg::pos(-1), FilterArg::kv("flags", "lanczos")],
                vec![s],
                vec![StreamKind::Video],
            ));
            let split = g.add_filter("split", vec![], vec![s], vec![StreamKind::Video, StreamKind::Video]);
            let palette = v(g.add_filter("palettegen", vec![FilterArg::kv("stats_mode", "diff")], vec![split[0].clone()], vec![StreamKind::Video]));
            Ok(v(g.add_filter(
                "paletteuse",
                vec![FilterArg::kv("dither", "bayer"), FilterArg::kv("bayer_scale", 5)],
                vec![split[1].clone(), palette],
                vec![StreamKind::Video],
            )))
        })?;
        p.output_option("loop", if get_bool(state, "loop", true) { "0" } else { "-1" });
        Ok(())
    }

    fn default_output(&self, input: &str, _: &State) -> Option<String> {
        Some(derive_output(input, "", Some("gif")))
    }
}

// ---------------------------------------------------------------- rotate

pub struct Rotate {
    manifest: Manifest,
}

impl Rotate {
    pub const ID: &'static str = "media.video.rotate";

    pub fn new() -> Self {
        let params = vec![
            input_param(MediaKind::Video),
            output_param(MediaKind::Video),
            ParamSpec::choice("rotate", "Rotate", &[("none", "None"), ("90", "Right 90°"), ("270", "Left 90°"), ("180", "180°")]).default_value("90"),
            ParamSpec::choice("flip", "Flip", &[("none", "None"), ("h", "Mirror"), ("v", "Upside down")]).default_value("none"),
        ];
        let layout = Layout::column(vec![files(), Layout::Preview, Layout::param("rotate"), Layout::param("flip"), Layout::Controls]);
        Self {
            manifest: manifest(Self::ID, "Rotate and flip", "video_editing", "Fix a sideways or mirrored video.", &["video.rotate", "video.flip"], params, layout, None),
        }
    }
}

impl Default for Rotate {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetLogic for Rotate {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn validate(&self, state: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let mut issues: Vec<Issue> = needs_video(media).into_iter().collect();
        if get_str(state, "rotate") == Some("none") && get_str(state, "flip") == Some("none") {
            issues.push(Issue::error(Some("rotate"), tr("Choose a rotation or a flip.")).with_fix(&tr("Rotate right"), Command::set("rotate", "90")));
        }
        issues
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        match get_str(state, "rotate").unwrap_or("none") {
            "90" => p.video_filter("transpose", vec![FilterArg::pos(1)])?,
            "270" => p.video_filter("transpose", vec![FilterArg::pos(2)])?,
            "180" => {
                p.video_filter("hflip", vec![])?;
                p.video_filter("vflip", vec![])?;
            }
            _ => {}
        }
        match get_str(state, "flip").unwrap_or("none") {
            "h" => p.video_filter("hflip", vec![])?,
            "v" => p.video_filter("vflip", vec![])?,
            _ => {}
        }
        h264(p, 18);
        p.request_copy(StreamKind::Audio);
        Ok(())
    }

    fn default_output(&self, input: &str, _: &State) -> Option<String> {
        Some(derive_output(input, "-rotated", Some("mp4")))
    }
}

// ---------------------------------------------------------------- speed

pub struct Speed {
    manifest: Manifest,
}

impl Speed {
    pub const ID: &'static str = "media.video.speed";

    pub fn new() -> Self {
        let params = vec![
            input_param(MediaKind::Video),
            output_param(MediaKind::Video),
            ParamSpec::choice(
                "speed",
                "Speed",
                &[("0.25", "0.25×"), ("0.5", "0.5×"), ("0.75", "0.75×"), ("1.25", "1.25×"), ("1.5", "1.5×"), ("2", "2×"), ("4", "4×")],
            )
            .default_value("2"),
            ParamSpec::new("keep_audio", "Keep sound", ParamKind::Bool).describe("Pitch stays natural").default_value(true),
        ];
        let layout = Layout::column(vec![files(), Layout::Preview, Layout::param("speed"), Layout::param("keep_audio"), Layout::Controls]);
        Self {
            manifest: manifest(Self::ID, "Change speed", "video_editing", "Speed a video up or slow it down, with natural-sounding audio.", &["video.speed", "audio.tempo"], params, layout, None),
        }
    }
}

impl Default for Speed {
    fn default() -> Self {
        Self::new()
    }
}

/// atempo accepts 0.5–2.0 per instance; chain it for larger factors.
pub fn atempo_chain(mut factor: f64) -> Vec<f64> {
    let mut out = Vec::new();
    while factor > 2.0 {
        out.push(2.0);
        factor /= 2.0;
    }
    while factor < 0.5 {
        out.push(0.5);
        factor /= 0.5;
    }
    out.push(factor);
    out
}

impl WidgetLogic for Speed {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn validate(&self, _: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        needs_video(media).into_iter().collect()
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        let speed: f64 = get_str(state, "speed").and_then(|s| s.parse().ok()).unwrap_or(2.0);
        p.video_filter("setpts", vec![FilterArg::pos(format!("PTS/{speed}"))])?;
        h264(p, 20);
        if get_bool(state, "keep_audio", true) && p.has(StreamKind::Audio) {
            for f in atempo_chain(speed) {
                p.audio_filter("atempo", vec![FilterArg::pos(format!("{f}"))])?;
            }
            p.set_encoder(StreamKind::Audio, "aac", vec![("b".into(), "160k".into())]);
        } else {
            p.drop_stream(StreamKind::Audio);
        }
        p.expected_duration = p.media.duration.map(|d| d / speed);
        Ok(())
    }

    fn default_output(&self, input: &str, state: &State) -> Option<String> {
        let s = get_str(state, "speed").unwrap_or("2");
        Some(derive_output(input, &format!("-{s}x"), Some("mp4")))
    }
}

// ---------------------------------------------------------------- loudness

pub struct Loudness {
    manifest: Manifest,
}

impl Loudness {
    pub const ID: &'static str = "media.audio.loudness";

    pub fn new() -> Self {
        let params = vec![
            input_param(MediaKind::Any),
            output_param(MediaKind::Any),
            ParamSpec::choice("target", "Target", &[("-14", "Streaming (−14 LUFS)"), ("-16", "Podcast (−16 LUFS)"), ("-23", "Broadcast (−23 LUFS)")])
                .describe("How loud the result should sound")
                .default_value("-16"),
        ];
        let layout = Layout::column(vec![files(), Layout::param("target"), Layout::Controls]);
        Self {
            manifest: manifest(
                Self::ID,
                "Even out loudness",
                "audio",
                "Make quiet or uneven audio a consistent, standard loudness. Video is copied untouched.",
                &["audio.loudnorm"],
                params,
                layout,
                None,
            ),
        }
    }
}

impl Default for Loudness {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetLogic for Loudness {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn validate(&self, _: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        media
            .filter(|m| m.main_audio().is_none())
            .map(|_| Issue::error(Some("input"), tr("The input has no audio stream.")))
            .into_iter()
            .collect()
    }

    fn build(&self, state: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        let target = get_str(state, "target").unwrap_or("-16").to_string();
        p.audio_filter("loudnorm", vec![FilterArg::kv("I", target), FilterArg::kv("TP", "-1.5"), FilterArg::kv("LRA", "11")])?;
        // loudnorm resamples to 192 kHz internally; bring it back to a normal rate.
        p.audio_filter("aresample", vec![FilterArg::pos(48000)])?;
        let out = get_str(state, "output").unwrap_or_default();
        let (encoder, options): (&str, Vec<(String, String)>) = match ext_of(out).as_deref() {
            Some("wav") => ("pcm_s16le", vec![]),
            Some("flac") => ("flac", vec![]),
            Some("mp3") => ("libmp3lame", vec![("b".into(), "192k".into())]),
            Some("opus" | "ogg" | "webm") => ("libopus", vec![("b".into(), "160k".into())]),
            _ => ("aac", vec![("b".into(), "192k".into())]),
        };
        p.set_encoder(StreamKind::Audio, encoder, options);
        p.request_copy(StreamKind::Video);
        Ok(())
    }

    fn default_output(&self, input: &str, _: &State) -> Option<String> {
        Some(derive_output(input, "-normalized", None))
    }
}

// ---------------------------------------------------------------- mute

pub struct Mute {
    manifest: Manifest,
}

impl Mute {
    pub const ID: &'static str = "media.video.mute";

    pub fn new() -> Self {
        let params = vec![input_param(MediaKind::Video), output_param(MediaKind::Video)];
        let layout = Layout::column(vec![files(), Layout::Controls]);
        Self {
            manifest: manifest(Self::ID, "Remove sound", "audio", "Remove the audio track. The video is copied without quality loss.", &["audio.remove"], params, layout, None),
        }
    }
}

impl Default for Mute {
    fn default() -> Self {
        Self::new()
    }
}

impl WidgetLogic for Mute {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn validate(&self, _: &State, media: Option<&MediaInfo>) -> Vec<Issue> {
        let mut issues: Vec<Issue> = needs_video(media).into_iter().collect();
        if media.is_some_and(|m| m.main_audio().is_none()) {
            issues.push(Issue::info(None, tr("This video has no sound already.")));
        }
        issues
    }

    fn build(&self, _: &State, p: &mut Pipeline) -> Result<(), WidgetError> {
        p.drop_stream(StreamKind::Audio);
        p.request_copy(StreamKind::Video);
        Ok(())
    }

    fn default_output(&self, input: &str, _: &State) -> Option<String> {
        Some(derive_output(input, "-muted", None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atempo_splits_large_factors() {
        assert_eq!(atempo_chain(4.0), vec![2.0, 2.0]);
        assert_eq!(atempo_chain(0.25), vec![0.5, 0.5]);
        assert_eq!(atempo_chain(1.5), vec![1.5]);
    }
}
