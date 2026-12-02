//! Understanding what the user wants without AI.
//!
//! * [`suggest`] looks at the dropped files and proposes the most likely jobs.
//! * [`parse_intent`] maps short sentences ("cut 0:15 to 1:25 and compress to 720p")
//!   to a tool and its parameters. Anything it cannot map is left for an AI layer.

use aui_core::media::MediaInfo;
use aui_core::time::parse_time;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::audio_extract::AudioExtractor;
use crate::basics::{FrameGrabber, GifMaker, Loudness, Mute, Rotate, Speed};
use crate::composite::{CompositeSpec, CompositeStep};
use crate::compressor::Compressor;
use crate::converter::Converter;
use crate::cutter::VideoCutter;

/// What to open: a single widget or an ad-hoc chain of widgets.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolRef {
    Widget { id: String },
    Composite { spec: CompositeSpec },
}

/// A tool plus the parameter values to start with (without input/output).
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub tool: ToolRef,
    pub values: Map<String, Value>,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct Suggestion {
    pub title: String,
    pub subtitle: String,
    /// Icon key: compress, cut, music, convert, scale, sparkle.
    pub icon: &'static str,
    pub plan: Plan,
}

fn label_of(widget: &str) -> &'static str {
    match widget {
        VideoCutter::ID => "Cut",
        Compressor::ID => "Compress",
        AudioExtractor::ID => "Audio",
        Converter::ID => "Convert",
        FrameGrabber::ID => "Frame",
        GifMaker::ID => "GIF",
        Rotate::ID => "Rotate",
        Speed::ID => "Speed",
        Loudness::ID => "Loudness",
        Mute::ID => "Mute",
        _ => "Step",
    }
}

/// Builds a plan from ordered steps `(prefix, widget id, values)`.
pub fn plan_steps(steps: Vec<(&str, &str, Map<String, Value>)>) -> Plan {
    if let [(_, widget, values)] = steps.as_slice() {
        let tool = ToolRef::Widget { id: widget.to_string() };
        let summary = summarize(&tool, values);
        return Plan { tool, values: values.clone(), summary };
    }
    let mut values = Map::new();
    let mut composite_steps = Vec::new();
    for (prefix, widget, v) in &steps {
        for (k, val) in v {
            values.insert(format!("{prefix}.{k}"), val.clone());
        }
        composite_steps.push(CompositeStep {
            prefix: prefix.to_string(),
            widget: widget.to_string(),
            label: Some(label_of(widget).to_string()),
        });
    }
    let names: Vec<&str> = steps.iter().map(|(_, w, _)| label_of(w)).collect();
    let tool = ToolRef::Composite {
        spec: CompositeSpec {
            id: format!("auto.{}", steps.iter().map(|s| s.0).collect::<Vec<_>>().join("_")),
            name: names.join(" + "),
            description: "Steps run together as one FFmpeg command.".into(),
            version: "0.1.0".into(),
            steps: composite_steps,
            presets: Map::new(),
        },
    };
    let summary = summarize(&tool, &values);
    Plan { tool, values, summary }
}

/// `75.5` → `1:15.5`, `3723` → `1:02:03`.
pub fn short_time(t: f64) -> String {
    let total_ms = (t.max(0.0) * 1000.0).round() as u64;
    let (h, m, s, ms) = (total_ms / 3_600_000, total_ms / 60_000 % 60, total_ms / 1000 % 60, total_ms % 1000);
    let frac = if ms == 0 { String::new() } else { format!(".{}", format!("{ms:03}").trim_end_matches('0')) };
    if h > 0 {
        format!("{h}:{m:02}:{s:02}{frac}")
    } else {
        format!("{m}:{s:02}{frac}")
    }
}

fn summarize_one(widget: &str, v: &Map<String, Value>) -> String {
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    match widget {
        VideoCutter::ID => {
            let start = v.get("start").and_then(Value::as_f64).unwrap_or(0.0);
            let end = v.get("end").and_then(Value::as_f64).map(short_time).unwrap_or_else(|| "end".into());
            let exact = if s("mode") == Some("accurate") { ", frame-accurate" } else { "" };
            format!("Cut {} → {end}{exact}", short_time(start))
        }
        Compressor::ID => {
            let mut parts = vec![match s("quality").unwrap_or("balanced") {
                "high" => "high quality",
                "small" => "small file",
                "tiny" => "smallest file",
                _ => "balanced",
            }
            .to_string()];
            if let Some(r) = s("resolution").filter(|r| *r != "original") {
                parts.push(format!("{r}p"));
            }
            if s("codec") == Some("h265") {
                parts.push("H.265".into());
            }
            format!("Compress · {}", parts.join(" · "))
        }
        AudioExtractor::ID => match s("format").unwrap_or("mp3") {
            "copy" => "Extract audio · original codec".into(),
            f => format!("Extract audio as {}", f.to_uppercase()),
        },
        Converter::ID => format!("Convert to {}", s("format").unwrap_or("mp4").to_uppercase()),
        FrameGrabber::ID => format!(
            "Save the frame at {} as {}",
            short_time(v.get("time").and_then(Value::as_f64).unwrap_or(0.0)),
            s("format").unwrap_or("png").to_uppercase()
        ),
        GifMaker::ID => format!(
            "GIF {} → {} · {} px",
            short_time(v.get("start").and_then(Value::as_f64).unwrap_or(0.0)),
            short_time(v.get("end").and_then(Value::as_f64).unwrap_or(5.0)),
            s("width").unwrap_or("480")
        ),
        Rotate::ID => {
            let mut parts = Vec::new();
            match s("rotate").unwrap_or("90") {
                "90" => parts.push("Rotate right"),
                "270" => parts.push("Rotate left"),
                "180" => parts.push("Rotate 180°"),
                _ => {}
            }
            match s("flip").unwrap_or("none") {
                "h" => parts.push("mirror"),
                "v" => parts.push("flip upside down"),
                _ => {}
            }
            if parts.is_empty() {
                "Rotate or flip".into()
            } else {
                parts.join(" + ")
            }
        }
        Speed::ID => format!("Speed {}×", s("speed").unwrap_or("2")),
        Loudness::ID => format!("Even out loudness · {} LUFS", s("target").unwrap_or("-16")),
        Mute::ID => "Remove sound".into(),
        id if id.starts_with("filter.") => format!("Apply the {} filter", &id[7..]),
        id => id.to_string(),
    }
}

/// One-line, human description of a tool with its values.
pub fn summarize(tool: &ToolRef, values: &Map<String, Value>) -> String {
    match tool {
        ToolRef::Widget { id } => summarize_one(id, values),
        ToolRef::Composite { spec } => spec
            .steps
            .iter()
            .map(|step| {
                let pre = format!("{}.", step.prefix);
                let sub: Map<String, Value> =
                    values.iter().filter_map(|(k, v)| k.strip_prefix(&pre).map(|r| (r.to_string(), v.clone()))).collect();
                summarize_one(&step.widget, &sub)
            })
            .collect::<Vec<_>>()
            .join("  +  "),
    }
}

fn map(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn suggestion(title: &str, subtitle: &str, icon: &'static str, widget: &str, values: Map<String, Value>) -> Suggestion {
    Suggestion { title: title.into(), subtitle: subtitle.into(), icon, plan: plan_steps(vec![("main", widget, values)]) }
}

/// Likely jobs for the given files, most useful first.
pub fn suggest(files: &[MediaInfo]) -> Vec<Suggestion> {
    let Some(m) = files.first() else { return Vec::new() };
    let mut out = Vec::new();
    let video = m.main_video();
    let audio = m.main_audio();
    let ext = std::path::Path::new(&m.path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if let Some(v) = video {
        let height = v.height.unwrap_or(0);
        if height > 720 {
            out.push(suggestion(
                "Make it shareable",
                "720p, balanced quality: small enough for chat apps",
                "scale",
                Compressor::ID,
                map(&[("resolution", json!("720")), ("quality", json!("balanced"))]),
            ));
        }
        out.push(suggestion("Compress", "Same resolution, much smaller file", "compress", Compressor::ID, Map::new()));
        out.push(suggestion("Cut a part", "Keep only the range you choose, instantly", "cut", VideoCutter::ID, Map::new()));
        if audio.is_some() {
            out.push(suggestion(
                "Extract audio",
                "Save the sound as MP3",
                "music",
                AudioExtractor::ID,
                map(&[("format", json!("mp3"))]),
            ));
        }
        out.push(suggestion("Make a GIF", "A few looping seconds", "gif", GifMaker::ID, Map::new()));
        out.push(suggestion("Save a frame", "One moment as a full-quality picture", "image", FrameGrabber::ID, Map::new()));
        if ext != "mp4" {
            out.push(suggestion(
                "Convert to MP4",
                "Plays everywhere; copies streams when it can",
                "convert",
                Converter::ID,
                map(&[("format", json!("mp4"))]),
            ));
        } else {
            out.push(suggestion(
                "Convert format",
                "MKV, MOV, WebM, AVI or TS",
                "convert",
                Converter::ID,
                map(&[("format", json!("mkv"))]),
            ));
        }
    } else if let Some(a) = audio {
        if a.codec.as_deref() != Some("mp3") {
            out.push(suggestion("Convert to MP3", "The most compatible audio format", "music", AudioExtractor::ID, map(&[("format", json!("mp3"))])));
        }
        out.push(suggestion("Cut a part", "Keep only the range you choose", "cut", VideoCutter::ID, Map::new()));
        out.push(suggestion("Even out loudness", "Podcast-standard volume", "volume", Loudness::ID, Map::new()));
        out.push(suggestion("Lossless FLAC", "Smaller than WAV, same quality", "music", AudioExtractor::ID, map(&[("format", json!("flac"))])));
        out.push(suggestion("Convert to WAV", "Uncompressed, for editing", "convert", AudioExtractor::ID, map(&[("format", json!("wav"))])));
    }
    out
}

/// Phrases the pattern parser understands for a tool, shown as hints. Each one works
/// when typed with that tool open.
pub fn examples(widget: &str) -> &'static [&'static str] {
    match widget {
        VideoCutter::ID => &["start at 0:10", "end at 1:30", "cut from 0:05 to 0:20", "keep the first 30 seconds"],
        Compressor::ID => &["make it 720p", "much smaller", "high quality", "use H.265"],
        AudioExtractor::ID => &["as MP3", "as FLAC", "as WAV"],
        Converter::ID => &["convert to MKV", "convert to MOV", "convert to WebM"],
        FrameGrabber::ID => &["at 0:05", "screenshot at 0:05 as jpg"],
        GifMaker::ID => &["gif from 0:02 to 0:06", "gif of the first 3 seconds"],
        Rotate::ID => &["rotate left", "rotate 180", "mirror"],
        Speed::ID => &["2x", "4x", "slow motion"],
        Loudness::ID => &["normalize"],
        _ => &[],
    }
}

/// Hints for the open tool (all steps of a composite).
pub fn tool_examples(tool: &ToolRef) -> Vec<&'static str> {
    match tool {
        ToolRef::Widget { id } => examples(id).to_vec(),
        ToolRef::Composite { spec } => spec.steps.iter().flat_map(|s| examples(&s.widget).iter().take(2).copied()).collect(),
    }
}

/// When a request isn't understood: phrasings for the tool it seems to be about, or
/// general ones.
pub fn suggest_phrasing(text: &str) -> Vec<&'static str> {
    let t = text.to_lowercase();
    let topics: [(&[&str], &str); 9] = [
        (&["cut", "trim", "clip", "keep", "remove the"], VideoCutter::ID),
        (&["compress", "small", "size", "big", "heavy", "quality", "resolution", "share"], Compressor::ID),
        (&["audio", "sound", "music", "mp3", "song"], AudioExtractor::ID),
        (&["convert", "format", "mkv", "mov", "webm", "avi"], Converter::ID),
        (&["frame", "picture", "photo", "image", "screenshot", "thumbnail"], FrameGrabber::ID),
        (&["gif", "animation", "loop"], GifMaker::ID),
        (&["rotate", "turn", "flip", "mirror", "sideways", "upside"], Rotate::ID),
        (&["speed", "fast", "slow", "timelapse"], Speed::ID),
        (&["loud", "quiet", "volume", "normalize"], Loudness::ID),
    ];
    let matched: Vec<&'static str> = topics
        .iter()
        .filter(|(keys, _)| keys.iter().any(|k| t.contains(k)))
        .flat_map(|(_, id)| examples(id).iter().copied())
        .take(4)
        .collect();
    if matched.is_empty() {
        vec!["cut from 0:15 to 1:25", "make it 720p", "extract the audio as MP3", "make a gif"]
    } else {
        matched
    }
}

const RESOLUTIONS: &[&str] = &["2160", "1440", "1080", "720", "480", "360"];
const RANGE_WORDS: &[&str] = &["from", "to", "until", "till", "between", "and", "first", "last", "at", "after", "-", "start", "end"];

fn unit_factor(word: &str) -> Option<f64> {
    match word {
        "s" | "sec" | "secs" | "second" | "seconds" => Some(1.0),
        "m" | "min" | "mins" | "minute" | "minutes" => Some(60.0),
        "h" | "hr" | "hour" | "hours" => Some(3600.0),
        _ => None,
    }
}

/// A time written as `90`, `1:25`, `15s`, `2min`, or a number followed by a unit word.
fn time_at(words: &[&str], i: usize) -> Option<f64> {
    let w = words[i];
    let next_unit = words.get(i + 1).and_then(|n| unit_factor(n));
    let split = w.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(w.len());
    let (num, suffix) = w.split_at(split);
    if num.is_empty() {
        return None;
    }
    let factor = if suffix.is_empty() { next_unit } else { Some(unit_factor(suffix)?) };
    let value = parse_time(num)?;
    let explicit = factor.is_some() || num.contains(':');
    if !explicit {
        let prev = i.checked_sub(1).map(|p| words[p]);
        if RESOLUTIONS.contains(&num) || !prev.is_some_and(|p| RANGE_WORDS.contains(&p)) {
            return None;
        }
    }
    Some(value * factor.unwrap_or(1.0))
}

/// Finds a time range: `from A to B`, `A-B`, `first N`, `last N`, `until B`, `from A`.
fn parse_range(words: &[&str], duration: Option<f64>) -> Option<(f64, Option<f64>)> {
    let times: Vec<(usize, f64)> = (0..words.len()).filter_map(|i| time_at(words, i).map(|t| (i, t))).collect();
    let prev = |i: usize| i.checked_sub(1).map(|p| words[p]).unwrap_or("");
    // "1 min from start", "the first minute", "30s from the beginning": a range from 0.
    let joined = words.join(" ");
    let from_start = ["from start", "from the start", "from the beginning", "from beginning"].iter().any(|p| joined.contains(p));
    if let (true, [(_, t)]) = (from_start, times.as_slice()) {
        return Some((0.0, Some(*t)));
    }
    if let Some(&(i, t)) = times.first() {
        match prev(i) {
            "first" => return Some((0.0, Some(t))),
            "last" => return duration.map(|d| ((d - t).max(0.0), None)),
            _ => {}
        }
    }
    match times.as_slice() {
        [] => None,
        [(i, t)] => match prev(*i) {
            "to" | "until" | "till" | "end" => Some((0.0, Some(*t))),
            _ => Some((*t, None)),
        },
        [(_, a), (_, b), ..] if b > a => Some((*a, Some(*b))),
        _ => None,
    }
}

/// Maps a short English request to a plan. Returns a hint when nothing matches.
pub fn parse_intent(text: &str, media: Option<&MediaInfo>) -> Result<Plan, String> {
    let lower = text.to_lowercase().replace(['–', '—'], "-");
    // Split "0:15-1:25" into separate tokens but keep "0:15".
    let spaced = lower.replace('-', " - ");
    let words: Vec<&str> = spaced
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '!' | '?'))
        .map(|w| w.trim_end_matches('.'))
        .filter(|w| !w.is_empty())
        .collect();
    let has = |keys: &[&str]| keys.iter().any(|k| lower.contains(k));
    let word = |keys: &[&str]| words.iter().find(|w| keys.contains(w)).copied();
    let duration = media.and_then(|m| m.duration);

    let range = parse_range(&words, duration);
    let wants_cut = range.is_some() || has(&["cut", "trim", "clip", "keep only", "remove the start", "shorten"]);

    let audio_format = word(&["mp3", "aac", "m4a", "wav", "flac", "opus"]).map(|f| if f == "m4a" { "aac" } else { f });
    let wants_audio = audio_format.is_some() || has(&["extract audio", "extract the audio", "audio only", "only the audio", "sound only", "rip audio", "get the audio"]);

    let resolution = words.iter().find_map(|w| {
        let w = w.trim_end_matches('p');
        if *w == *"4k" {
            Some("2160")
        } else {
            RESOLUTIONS.iter().find(|r| **r == w).copied()
        }
    });
    let hevc = has(&["h265", "h.265", "hevc"]);
    let wants_compress = resolution.is_some()
        || hevc
        || has(&["compress", "smaller", "shrink", "reduce", "small", "lighter", "file size", "whatsapp", "telegram", "email", "discord"])
        || has(&["high quality", "best quality", "good quality", "keep quality", "tiny", "smallest"]);
    let quality = if has(&["tiny", "smallest", "as small as possible", "minimum size"]) {
        Some("tiny")
    } else if has(&["much smaller", "very small"]) {
        Some("small")
    } else if has(&["high quality", "best quality", "good quality", "keep quality", "lossless"]) {
        Some("high")
    } else {
        None
    };
    let container = word(&["mp4", "mkv", "mov", "webm", "avi", "ts"]);

    // Jobs that stand alone and take the time range themselves.
    if word(&["gif", "gifs"]).is_some() {
        let mut v = Map::new();
        if let Some((start, end)) = range {
            v.insert("start".into(), json!(start));
            v.insert("end".into(), json!(end.unwrap_or(start + 5.0)));
        }
        return Ok(plan_steps(vec![("gif", GifMaker::ID, v)]));
    }
    if has(&["screenshot", "snapshot", "still image", "thumbnail", "a frame", "the frame", "picture of", "photo of"]) {
        let mut v = Map::new();
        if let Some((t, _)) = range {
            v.insert("time".into(), json!(t));
        }
        if word(&["jpg", "jpeg"]).is_some() {
            v.insert("format".into(), json!("jpg"));
        }
        return Ok(plan_steps(vec![("frame", FrameGrabber::ID, v)]));
    }

    let rotate = if has(&["rotate left", "turn left", "counterclockwise", "counter-clockwise", "anticlockwise", "anti-clockwise"]) {
        Some("270")
    } else if has(&["upside down", "180"]) && has(&["rotate", "turn", "upside"]) {
        Some("180")
    } else if has(&["rotate", "turn it", "sideways", "portrait", "landscape"]) {
        Some("90")
    } else {
        None
    };
    let flip = if has(&["mirror", "flip horizontal", "horizontally"]) {
        Some("h")
    } else if has(&["flip vertical", "vertically"]) {
        Some("v")
    } else if has(&["flip"]) {
        Some("h")
    } else {
        None
    };
    let speed_factor = words.iter().find_map(|w| {
        let n = w.strip_suffix('x').or_else(|| w.strip_suffix('×'))?;
        ["0.25", "0.5", "0.75", "1.25", "1.5", "2", "4"].iter().find(|o| **o == n).copied()
    });
    let speed = speed_factor.or_else(|| {
        if has(&["slow motion", "slow-mo", "slowmo", "slow down", "slower"]) {
            Some("0.5")
        } else if has(&["speed up", "faster", "fast forward", "timelapse", "time-lapse"]) {
            Some("2")
        } else {
            None
        }
    });
    let wants_mute = has(&["mute", "remove audio", "remove the audio", "remove sound", "remove the sound", "no sound", "without sound", "without audio", "silent", "strip audio"]);
    let wants_loudness = !wants_mute && has(&["normalize", "normalise", "loudness", "louder", "volume", "too quiet", "even out"]);

    let mut steps: Vec<(&str, &str, Map<String, Value>)> = Vec::new();
    if wants_cut {
        let mut v = Map::new();
        if let Some((start, end)) = range {
            v.insert("start".into(), json!(start));
            v.insert("end".into(), end.map(Value::from).unwrap_or(Value::Null));
        }
        if has(&["exact", "accurate", "precise", "frame"]) {
            v.insert("mode".into(), json!("accurate"));
        }
        steps.push(("cut", VideoCutter::ID, v));
    }
    if rotate.is_some() || flip.is_some() {
        steps.push((
            "rotate",
            Rotate::ID,
            map(&[("rotate", json!(rotate.unwrap_or("none"))), ("flip", json!(flip.unwrap_or("none")))]),
        ));
    }
    if let Some(s) = speed {
        steps.push(("speed", Speed::ID, map(&[("speed", json!(s))])));
    }
    if wants_mute {
        steps.push(("mute", Mute::ID, Map::new()));
    } else if wants_loudness {
        steps.push(("loud", Loudness::ID, Map::new()));
    }
    if wants_audio {
        steps.push(("audio", AudioExtractor::ID, map(&[("format", json!(audio_format.unwrap_or("mp3")))])));
    } else if wants_compress {
        let mut v = Map::new();
        if let Some(r) = resolution {
            v.insert("resolution".into(), json!(r));
        }
        if let Some(q) = quality {
            v.insert("quality".into(), json!(q));
        }
        if hevc {
            v.insert("codec".into(), json!("h265"));
        }
        steps.push(("compress", Compressor::ID, v));
    } else if let Some(c) = container {
        steps.push(("convert", Converter::ID, map(&[("format", json!(c))])));
    }
    if steps.is_empty() {
        return Err("I can't map that without AI yet. Try: \"cut 0:15 to 1:25\", \"compress to 720p\", \"extract mp3\" or \"convert to mkv\".".into());
    }
    Ok(plan_steps(steps))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widgets(plan: &Plan) -> Vec<String> {
        match &plan.tool {
            ToolRef::Widget { id } => vec![id.clone()],
            ToolRef::Composite { spec } => spec.steps.iter().map(|s| s.widget.clone()).collect(),
        }
    }

    #[test]
    fn cut_and_compress() {
        let p = parse_intent("Cut from 0:15 to 1:25 and compress it to 720p", None).unwrap();
        assert_eq!(widgets(&p), vec![VideoCutter::ID, Compressor::ID]);
        assert_eq!(p.values["cut.start"], json!(15.0));
        assert_eq!(p.values["cut.end"], json!(85.0));
        assert_eq!(p.values["compress.resolution"], json!("720"));
        assert_eq!(p.summary, "Cut 0:15 → 1:25  +  Compress · balanced · 720p");
    }

    #[test]
    fn ranges() {
        let p = parse_intent("keep the first 30 seconds", None).unwrap();
        assert_eq!((p.values["start"].clone(), p.values["end"].clone()), (json!(0.0), json!(30.0)));
        let p = parse_intent("trim 0:10-0:20", None).unwrap();
        assert_eq!(p.values["end"], json!(20.0));
        let media = MediaInfo { duration: Some(100.0), ..Default::default() };
        let p = parse_intent("last 10s", Some(&media)).unwrap();
        assert_eq!(p.values["start"], json!(90.0));
        let p = parse_intent("from 2min", None).unwrap();
        assert_eq!(p.values["start"], json!(120.0));
    }

    #[test]
    fn single_tools() {
        assert_eq!(widgets(&parse_intent("extract the audio as flac", None).unwrap()), vec![AudioExtractor::ID]);
        assert_eq!(widgets(&parse_intent("convert to mkv", None).unwrap()), vec![Converter::ID]);
        let p = parse_intent("make it smaller for whatsapp", None).unwrap();
        assert_eq!(widgets(&p), vec![Compressor::ID]);
        // 720 is a resolution here, not a time.
        let p = parse_intent("compress to 720", None).unwrap();
        assert_eq!(widgets(&p), vec![Compressor::ID]);
        assert!(parse_intent("make it pretty", None).is_err());
    }

    #[test]
    fn every_hint_is_understood() {
        // Hints must work when typed: each maps to its own tool.
        for id in [Compressor::ID, AudioExtractor::ID, Converter::ID, GifMaker::ID, Rotate::ID, Speed::ID, Loudness::ID] {
            for ex in examples(id) {
                let p = parse_intent(ex, None).unwrap_or_else(|e| panic!("{ex}: {e}"));
                assert!(widgets(&p).contains(&id.to_string()), "{ex} → {:?}", widgets(&p));
            }
        }
        assert_eq!(widgets(&parse_intent("cut from 0:05 to 0:20", None).unwrap()), vec![VideoCutter::ID]);
        assert_eq!(widgets(&parse_intent("screenshot at 0:05 as jpg", None).unwrap()), vec![FrameGrabber::ID]);
        assert_eq!(suggest_phrasing("I want to trim this")[0], "start at 0:10");
    }

    #[test]
    fn range_from_start() {
        // The user's sentence: audio of the first minute only.
        let p = parse_intent("extract audio from this file only 1 min from start", None).unwrap();
        assert_eq!(widgets(&p), vec![VideoCutter::ID, AudioExtractor::ID]);
        assert_eq!(p.values["cut.start"], json!(0.0));
        assert_eq!(p.values["cut.end"], json!(60.0));
    }

    #[test]
    fn dictated_sentence() {
        // Exactly what tinyasr produced from synthesized speech.
        let p = parse_intent("Cut from 15 seconds to 1 minute and compress it to 720p.", None).unwrap();
        assert_eq!(widgets(&p), vec![VideoCutter::ID, Compressor::ID]);
        assert_eq!(p.values["cut.start"], json!(15.0));
        assert_eq!(p.values["cut.end"], json!(60.0));
        assert_eq!(p.values["compress.resolution"], json!("720"));
    }

    #[test]
    fn everyday_jobs() {
        let p = parse_intent("make a gif from 0:05 to 0:09", None).unwrap();
        assert_eq!(widgets(&p), vec![GifMaker::ID]);
        assert_eq!(p.values["end"], json!(9.0));
        assert_eq!(widgets(&parse_intent("take a screenshot at 1:02", None).unwrap()), vec![FrameGrabber::ID]);
        let p = parse_intent("rotate left and make it 2x faster", None).unwrap();
        assert_eq!(widgets(&p), vec![Rotate::ID, Speed::ID]);
        assert_eq!(p.values["rotate.rotate"], json!("270"));
        assert_eq!(widgets(&parse_intent("remove the sound", None).unwrap()), vec![Mute::ID]);
        assert_eq!(widgets(&parse_intent("it's too quiet, normalize it", None).unwrap()), vec![Loudness::ID]);
        assert_eq!(widgets(&parse_intent("slow motion", None).unwrap()), vec![Speed::ID]);
    }

    #[test]
    fn short_times() {
        assert_eq!(short_time(75.5), "1:15.5");
        assert_eq!(short_time(3723.0), "1:02:03");
        assert_eq!(short_time(9.0), "0:09");
    }
}
