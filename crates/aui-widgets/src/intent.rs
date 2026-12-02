//! Understanding what the user wants without AI.
//!
//! * [`suggest`] looks at the dropped files and proposes the most likely jobs.
//! * [`parse_intent`] maps short sentences ("cut 0:15 to 1:25 and compress to 720p")
//!   to a tool and its parameters. Anything it cannot map is left for an AI layer.

use aui_core::i18n::{self, tr, Lang};
use aui_core::media::MediaInfo;
use aui_core::tf;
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
    let num = |k: &str, d: f64| v.get(k).and_then(Value::as_f64).unwrap_or(d);
    match widget {
        VideoCutter::ID => {
            let end = v.get("end").and_then(Value::as_f64).map(short_time).unwrap_or_else(|| tr("end"));
            let exact = if s("mode") == Some("accurate") { tr(", frame-accurate") } else { String::new() };
            tf!("Cut {1} → {2}{3}", short_time(num("start", 0.0)), end, exact)
        }
        Compressor::ID => {
            let mut parts = vec![match s("quality").unwrap_or("balanced") {
                "high" => tr("high quality"),
                "small" => tr("small file"),
                "tiny" => tr("smallest file"),
                _ => tr("balanced"),
            }];
            if let Some(r) = s("resolution").filter(|r| *r != "original") {
                parts.push(format!("{r}p"));
            }
            if s("codec") == Some("h265") {
                parts.push("H.265".into());
            }
            tf!("Compress · {1}", parts.join(" · "))
        }
        AudioExtractor::ID => match s("format").unwrap_or("mp3") {
            "copy" => tr("Extract audio · original codec"),
            f => tf!("Extract audio as {1}", f.to_uppercase()),
        },
        Converter::ID => tf!("Convert to {1}", s("format").unwrap_or("mp4").to_uppercase()),
        FrameGrabber::ID => tf!("Save the frame at {1} as {2}", short_time(num("time", 0.0)), s("format").unwrap_or("png").to_uppercase()),
        GifMaker::ID => tf!("GIF {1} → {2} · {3} px", short_time(num("start", 0.0)), short_time(num("end", 5.0)), s("width").unwrap_or("480")),
        Rotate::ID => {
            let mut parts = Vec::new();
            match s("rotate").unwrap_or("90") {
                "90" => parts.push(tr("Rotate right")),
                "270" => parts.push(tr("Rotate left")),
                "180" => parts.push(tr("Rotate 180°")),
                _ => {}
            }
            match s("flip").unwrap_or("none") {
                "h" => parts.push(tr("mirror")),
                "v" => parts.push(tr("flip upside down")),
                _ => {}
            }
            if parts.is_empty() {
                tr("Rotate or flip")
            } else {
                parts.join(" + ")
            }
        }
        Speed::ID => tf!("Speed {1}×", s("speed").unwrap_or("2")),
        Loudness::ID => tf!("Even out loudness · {1} LUFS", s("target").unwrap_or("-16")),
        Mute::ID => tr("Remove sound"),
        id if id.starts_with("filter.") => tf!("Apply the {1} filter", &id[7..]),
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

fn suggestion(title: String, subtitle: String, icon: &'static str, widget: &str, values: Map<String, Value>) -> Suggestion {
    Suggestion { title, subtitle, icon, plan: plan_steps(vec![("main", widget, values)]) }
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
                tr("Make it shareable"),
                tr("720p, balanced quality: small enough for chat apps"),
                "scale",
                Compressor::ID,
                map(&[("resolution", json!("720")), ("quality", json!("balanced"))]),
            ));
        }
        out.push(suggestion(tr("Compress"), tr("Same resolution, much smaller file"), "compress", Compressor::ID, Map::new()));
        out.push(suggestion(tr("Cut a part"), tr("Keep only the range you choose, instantly"), "cut", VideoCutter::ID, Map::new()));
        if audio.is_some() {
            out.push(suggestion(
                tr("Extract audio"),
                tr("Save the sound as MP3"),
                "music",
                AudioExtractor::ID,
                map(&[("format", json!("mp3"))]),
            ));
        }
        out.push(suggestion(tr("Make a GIF"), tr("A few looping seconds"), "gif", GifMaker::ID, Map::new()));
        out.push(suggestion(tr("Save a frame"), tr("One moment as a full-quality picture"), "image", FrameGrabber::ID, Map::new()));
        if ext != "mp4" {
            out.push(suggestion(
                tr("Convert to MP4"),
                tr("Plays everywhere; copies streams when it can"),
                "convert",
                Converter::ID,
                map(&[("format", json!("mp4"))]),
            ));
        } else {
            out.push(suggestion(
                tr("Convert format"),
                tr("MKV, MOV, WebM, AVI or TS"),
                "convert",
                Converter::ID,
                map(&[("format", json!("mkv"))]),
            ));
        }
    } else if let Some(a) = audio {
        if a.codec.as_deref() != Some("mp3") {
            out.push(suggestion(tr("Convert to MP3"), tr("The most compatible audio format"), "music", AudioExtractor::ID, map(&[("format", json!("mp3"))])));
        }
        out.push(suggestion(tr("Cut a part"), tr("Keep only the range you choose"), "cut", VideoCutter::ID, Map::new()));
        out.push(suggestion(tr("Even out loudness"), tr("Podcast-standard volume"), "volume", Loudness::ID, Map::new()));
        out.push(suggestion(tr("Lossless FLAC"), tr("Smaller than WAV, same quality"), "music", AudioExtractor::ID, map(&[("format", json!("flac"))])));
        out.push(suggestion(tr("Convert to WAV"), tr("Uncompressed, for editing"), "convert", AudioExtractor::ID, map(&[("format", json!("wav"))])));
    }
    out
}

/// Phrases the pattern parser understands for a tool, shown as hints. Each one works
/// when typed with that tool open. They follow the interface language.
pub fn examples(widget: &str) -> Vec<&'static str> {
    if i18n::lang() == Lang::Fa {
        return examples_fa(widget);
    }
    match widget {
        VideoCutter::ID => vec!["start at 0:10", "end at 1:30", "cut from 0:05 to 0:20", "keep the first 30 seconds"],
        Compressor::ID => vec!["make it 720p", "much smaller", "high quality", "use H.265"],
        AudioExtractor::ID => vec!["as MP3", "as FLAC", "as WAV"],
        Converter::ID => vec!["convert to MKV", "convert to MOV", "convert to WebM"],
        FrameGrabber::ID => vec!["at 0:05", "screenshot at 0:05 as jpg"],
        GifMaker::ID => vec!["gif from 0:02 to 0:06", "gif of the first 3 seconds"],
        Rotate::ID => vec!["rotate left", "rotate 180", "mirror"],
        Speed::ID => vec!["2x", "4x", "slow motion"],
        Loudness::ID => vec!["normalize"],
        _ => Vec::new(),
    }
}

/// The same hints in Persian.
pub fn examples_fa(widget: &str) -> Vec<&'static str> {
    match widget {
        VideoCutter::ID => vec!["شروع از 0:10", "پایان 1:30", "برش از 0:05 تا 0:20", "30 ثانیه اول"],
        Compressor::ID => vec!["720p کن", "خیلی کوچک‌تر", "کیفیت بالا", "با H.265"],
        AudioExtractor::ID => vec!["به صورت MP3", "به صورت FLAC", "به صورت WAV"],
        Converter::ID => vec!["تبدیل به MKV", "تبدیل به MOV", "تبدیل به WebM"],
        FrameGrabber::ID => vec!["عکس در 0:05", "اسکرین‌شات از ثانیه 5"],
        GifMaker::ID => vec!["گیف از 0:02 تا 0:06", "گیف از 3 ثانیه اول"],
        Rotate::ID => vec!["به چپ بچرخون", "180 درجه بچرخون", "آینه کن"],
        Speed::ID => vec!["2 برابر سریع‌تر", "4 برابر", "اسلوموشن"],
        Loudness::ID => vec!["نرمال کن"],
        _ => Vec::new(),
    }
}

/// Hints for the open tool (all steps of a composite).
pub fn tool_examples(tool: &ToolRef) -> Vec<&'static str> {
    match tool {
        ToolRef::Widget { id } => examples(id),
        ToolRef::Composite { spec } => spec.steps.iter().flat_map(|s| examples(&s.widget).into_iter().take(2)).collect(),
    }
}

/// When a request isn't understood: phrasings for the tool it seems to be about, or
/// general ones. Works for English and Persian requests; answers in the interface language.
pub fn suggest_phrasing(text: &str) -> Vec<&'static str> {
    let t = canonical(text);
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
        .flat_map(|(_, id)| examples(id))
        .take(4)
        .collect();
    if matched.is_empty() {
        if i18n::lang() == Lang::Fa {
            vec!["برش از 0:15 تا 1:25", "720p کن", "صدا را به صورت MP3 جدا کن", "گیف بساز"]
        } else {
            vec!["cut from 0:15 to 1:25", "make it 720p", "extract the audio as MP3", "make a gif"]
        }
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

// ---------------------------------------------------------------- Persian and number words

fn is_range_word(w: &str) -> bool {
    RANGE_WORDS.contains(&w) || matches!(w, "از" | "تا" | "بین" | "در" | "اولین" | "آخرین")
}

fn is_unit_word(w: &str) -> bool {
    (w.len() > 1 && unit_factor(w).is_some()) || w.starts_with("ثانیه") || w.starts_with("دقیقه") || w.starts_with("ساعت")
}

/// `ten`, `twenty-five`, `ده`, `بیست و پنج`: numbers written as words, both languages.
fn number_word(w: &str) -> Option<u32> {
    Some(match w {
        "zero" | "صفر" => 0,
        "one" | "یک" => 1,
        "two" | "دو" => 2,
        "three" | "سه" => 3,
        "four" | "چهار" => 4,
        "five" | "پنج" => 5,
        "six" | "شش" => 6,
        "seven" | "هفت" => 7,
        "eight" | "هشت" => 8,
        "nine" | "نه" => 9,
        "ten" | "ده" => 10,
        "eleven" | "یازده" => 11,
        "twelve" | "دوازده" => 12,
        "thirteen" | "سیزده" => 13,
        "fourteen" | "چهارده" => 14,
        "fifteen" | "پانزده" => 15,
        "sixteen" | "شانزده" => 16,
        "seventeen" | "هفده" => 17,
        "eighteen" | "هجده" => 18,
        "nineteen" | "نوزده" => 19,
        "twenty" | "بیست" => 20,
        "thirty" | "سی" => 30,
        "forty" | "چهل" => 40,
        "fifty" | "پنجاه" => 50,
        "sixty" | "شصت" => 60,
        "seventy" | "هفتاد" => 70,
        "eighty" | "هشتاد" => 80,
        "ninety" | "نود" => 90,
        _ => return None,
    })
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '!' | '?'))
        .map(|w| w.trim_end_matches('.'))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Replaces number words with digits where a number is expected: before a time unit,
/// after a range word ("from ten to twenty") or before "times"/"برابر". "نه"/"یک" in other
/// places stay words ("no", "a").
fn numberize(words: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        if let Some(n) = number_word(&words[i]) {
            let (mut value, mut used) = (n, 1);
            if n >= 20 && n % 10 == 0 {
                let mut j = i + 1;
                if words.get(j).is_some_and(|c| matches!(c.as_str(), "and" | "و" | "-")) {
                    j += 1;
                }
                if let Some(u) = words.get(j).and_then(|w| number_word(w)).filter(|u| (1..=9).contains(u)) {
                    value = n + u;
                    used = j + 1 - i;
                }
            }
            let next = words.get(i + used).map(String::as_str);
            let prev = out.last().map(String::as_str);
            if next.is_some_and(|n| is_unit_word(n) || n == "برابر" || n == "times") || prev.is_some_and(is_range_word) {
                out.push(value.to_string());
                i += used;
                continue;
            }
        }
        out.push(words[i].clone());
        i += 1;
    }
    out
}

fn is_plain_number(w: &str) -> bool {
    w.parse::<f64>().is_ok()
}

fn fa_unit(t: &str) -> Option<&'static str> {
    if t.starts_with("ثانیه") {
        Some("seconds")
    } else if t.starts_with("دقیقه") {
        Some("minutes")
    } else if t.starts_with("ساعت") {
        Some("hours")
    } else {
        None
    }
}

/// Persian function words, units and word order → the English words the parser reads
/// ("30 ثانیه اول" → "first 30 seconds", "ثانیه 5" → "5 seconds", "2 برابر" → "2x").
fn fa_tokens(words: Vec<String>) -> Vec<String> {
    let at = |i: usize| words.get(i).map(String::as_str).unwrap_or("");
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        let t = at(i);
        if is_plain_number(t) {
            if let Some(u) = fa_unit(at(i + 1)) {
                match at(i + 2) {
                    "اول" | "ابتدا" | "اولش" => {
                        out.extend(["first".into(), t.to_string(), u.to_string()]);
                        i += 3;
                        continue;
                    }
                    "آخر" | "انتها" | "آخرش" | "اخر" => {
                        out.extend(["last".into(), t.to_string(), u.to_string()]);
                        i += 3;
                        continue;
                    }
                    _ => {}
                }
            }
            if at(i + 1) == "برابر" {
                out.push(format!("{t}x"));
                i += 2;
                continue;
            }
        }
        if let Some(u) = fa_unit(t) {
            if is_plain_number(at(i + 1)) && !out.last().is_some_and(|p| is_plain_number(p)) {
                out.extend([at(i + 1).to_string(), u.to_string()]);
                i += 2;
            } else {
                out.push(u.to_string());
                i += 1;
            }
            continue;
        }
        match (t, at(i + 1)) {
            ("از", "اول" | "ابتدا" | "شروع" | "اولش") => {
                out.extend(["from".into(), "start".into()]);
                i += 2;
                continue;
            }
            ("تا", "آخر" | "انتها" | "آخرش" | "اخر") => {
                out.extend(["to".into(), "end".into()]);
                i += 2;
                continue;
            }
            _ => {}
        }
        out.push(
            match t {
                "از" => "from",
                "تا" => "to",
                "بین" => "between",
                "و" => "and",
                "در" | "لحظه" => "at",
                "شروع" | "ابتدا" => "start",
                "پایان" | "انتها" | "آخر" => "end",
                "اولین" | "اول" => "first",
                "آخرین" => "last",
                "درجه" => "degrees",
                "فقط" => "only",
                "دقیق" => "exact",
                other => other,
            }
            .to_string(),
        );
        i += 1;
    }
    out
}

/// What a Persian request means, as the English words and structure the parser reads.
fn fa_canonical(norm: &str) -> String {
    // Phrases that would otherwise clash with other words ("حجم" is both size and volume).
    let mut t = norm.to_string();
    for (from, to) in [("حجم صدا", " normalize volume "), ("بلندی صدا", " normalize volume "), ("اچ 265", " h265 "), ("اچ265", " h265 ")] {
        t = t.replace(from, to);
    }
    let raw = tokens(&t);
    let toks = fa_tokens(numberize(raw.clone()));
    let any = |keys: &[&str]| keys.iter().any(|k| t.contains(k));
    let word_start = |keys: &[&str]| raw.iter().any(|w| keys.iter().any(|k| w.starts_with(k)));

    let slow = word_start(&["کند", "آهسته", "اسلو"]);
    let fast = !slow && word_start(&["تند", "سریع", "سرعت", "تایملپس"]);
    let rotate = any(&["بچرخ", "چرخش", "چرخاند"]);

    let mut extra: Vec<&str> = Vec::new();
    let mut add = |cond: bool, words: &'static str| {
        if cond {
            extra.push(words);
        }
    };
    add(any(&["برش", "ببر", "کات", "قطع کن", "کوتاه کن", "کوتاهش"]), "cut");
    add(
        any(&["استخراج صدا", "استخراج صوت", "جدا کردن صدا", "صدا رو جدا", "صدا را جدا", "صدارو جدا", "صداشو جدا", "فقط صدا", "فقط صوت", "صدا رو بده", "صدا را بده"]),
        "extract the audio",
    );
    add(
        any(&["بیصدا", "بدون صدا", "صدا رو حذف", "صدا را حذف", "حذف صدا", "صدا رو بردار", "صدا را بردار", "صدارو حذف", "صداشو حذف", "صدا نداشته"]),
        "mute",
    );
    add(
        any(&["نرمال", "ولوم", "صدا کمه", "صدا خیلی کم", "صدا آروم", "صدا آرام", "صدا ضعیف", "صدا رو بلند", "صدا را بلند", "همسطح", "یکسان"]),
        "normalize",
    );
    add(
        any(&["فشرده", "کمحجم", "کم حجم", "کاهش حجم", "حجم رو کم", "حجم را کم", "حجمش", "حجم فایل", "کوچک", "کوچیک", "سبک", "واتساپ", "واتساب", "واتس اپ", "تلگرام", "ایمیل", "دیسکورد", "اینستاگرام"]),
        "compress",
    );
    add(any(&["کمترین حجم", "کوچکترین", "کمحجمترین"]), "smallest");
    add(any(&["خیلی کوچک", "خیلی کوچیک", "خیلی کمحجم", "خیلی کم حجم"]), "much smaller");
    add(any(&["کیفیت بالا", "بهترین کیفیت", "کیفیت خوب", "با کیفیت", "کیفیت رو نگه", "کیفیت را نگه"]), "high quality");
    add(any(&["گیف", "جیف"]), "gif");
    add(word_start(&["عکس", "اسکرین", "تامبنیل"]) || any(&["تصویر از", "یک فریم", "فریم رو", "فریم را"]), "screenshot");
    add(rotate, "rotate");
    add(rotate && any(&["چپ"]), "rotate left");
    add(rotate && any(&["وارونه", "سر و ته", "سروته"]), "upside down");
    add(any(&["آینه", "آیینه", "قرینه"]), "mirror");
    add(slow, "slow motion");
    add(fast, "speed up");
    add(any(&["تایملپس"]), "timelapse");
    add(any(&["نصف"]) && (slow || fast), "0.5x");

    // "2 برابر آهسته" is half speed, not double.
    let toks: Vec<String> = toks
        .into_iter()
        .map(|w| match w.strip_suffix('x').and_then(|n| n.parse::<f64>().ok()) {
            Some(n) if slow && n > 1.0 => format!("{}x", ((1.0 / n) * 100.0).round() / 100.0),
            _ => w,
        })
        .collect();
    format!("{} {}", toks.join(" "), extra.join(" "))
}

/// The request in one canonical form: ASCII digits and punctuation, and, for Persian,
/// the equivalent English words ("برش از ۰:۱۵ تا ۱:۲۵" → "from 0:15 to 1:25 cut").
pub fn canonical(text: &str) -> String {
    let norm = i18n::normalize(&text.to_lowercase());
    if i18n::has_persian(&norm) {
        fa_canonical(&norm)
    } else {
        norm.replace(['–', '—'], "-")
    }
}

/// A whole-message command ("run", "undo"…), in English or Persian.
pub fn command_word(text: &str) -> Option<&'static str> {
    let norm = i18n::normalize(&text.to_lowercase());
    let t = norm.trim().trim_matches(|c: char| ".!?,".contains(c)).trim();
    Some(match t {
        "run" | "run it" | "go" | "start" | "execute" | "do it" | "اجرا" | "اجرا کن" | "اجراش کن" | "شروع کن" | "شروع" | "برو" | "انجام بده" | "انجامش بده" | "بزن بریم" => "run",
        "undo" | "برگردان" | "واگرد" | "بازگردانی" | "برگرد" => "undo",
        "redo" | "ردو" | "بازانجام" => "redo",
        "reset" | "ریست" | "بازنشانی" => "reset",
        "close" | "ببند" | "بستن" => "close",
        "cancel" | "لغو" | "لغو کن" | "کنسل" => "cancel",
        _ => return None,
    })
}

/// Maps a short request, in English or Persian, to a plan. Returns a hint when nothing matches.
pub fn parse_intent(text: &str, media: Option<&MediaInfo>) -> Result<Plan, String> {
    let lower = canonical(text);
    // Split "0:15-1:25" into separate tokens but keep "0:15".
    let spaced = lower.replace('-', " - ");
    let owned = numberize(tokens(&spaced));
    let words: Vec<&str> = owned.iter().map(String::as_str).collect();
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
        return Err(tr("I can't map that without AI yet. Try: \"cut 0:15 to 1:25\", \"compress to 720p\", \"extract mp3\" or \"convert to mkv\"."));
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
    fn persian_hints_are_understood() {
        for id in [VideoCutter::ID, Compressor::ID, AudioExtractor::ID, Converter::ID, FrameGrabber::ID, GifMaker::ID, Rotate::ID, Speed::ID, Loudness::ID] {
            for ex in examples_fa(id) {
                let p = parse_intent(ex, None).unwrap_or_else(|e| panic!("{ex}: {e}"));
                assert!(widgets(&p).contains(&id.to_string()), "{ex} → {:?}", widgets(&p));
            }
        }
    }

    #[test]
    fn persian_requests() {
        let p = parse_intent("از ۰:۱۵ تا ۱:۲۵ رو ببر و ۷۲۰ کن", None).unwrap();
        assert_eq!(widgets(&p), vec![VideoCutter::ID, Compressor::ID]);
        assert_eq!((p.values["cut.start"].clone(), p.values["cut.end"].clone()), (json!(15.0), json!(85.0)));
        assert_eq!(p.values["compress.resolution"], json!("720"));

        let p = parse_intent("فقط صدای ویدیو رو به صورت mp3 بده", None).unwrap();
        assert_eq!(widgets(&p), vec![AudioExtractor::ID]);
        assert_eq!(p.values["format"], json!("mp3"));

        let p = parse_intent("۳۰ ثانیه اول", None).unwrap();
        assert_eq!((p.values["start"].clone(), p.values["end"].clone()), (json!(0.0), json!(30.0)));

        // The unit comes first in Persian speech: "second 2 to second 6".
        let p = parse_intent("گیف از ثانیه ۲ تا ثانیه ۶", None).unwrap();
        assert_eq!(widgets(&p), vec![GifMaker::ID]);
        assert_eq!((p.values["start"].clone(), p.values["end"].clone()), (json!(2.0), json!(6.0)));

        assert_eq!(widgets(&parse_intent("صدا را حذف کن", None).unwrap()), vec![Mute::ID]);
        let p = parse_intent("ویدیو رو به چپ بچرخون", None).unwrap();
        assert_eq!(p.values["rotate"], json!("270"));
        let p = parse_intent("دو برابر سریعتر", None).unwrap();
        assert_eq!((widgets(&p), p.values["speed"].clone()), (vec![Speed::ID.to_string()], json!("2")));
        let p = parse_intent("اسلوموشن", None).unwrap();
        assert_eq!(p.values["speed"], json!("0.5"));
        let p = parse_intent("چهار برابر آهسته", None).unwrap();
        assert_eq!(p.values["speed"], json!("0.25"));

        let media = MediaInfo { duration: Some(100.0), ..Default::default() };
        let p = parse_intent("ده ثانیه آخر", Some(&media)).unwrap();
        assert_eq!(p.values["start"], json!(90.0));
        let p = parse_intent("از بیست و پنج ثانیه تا یک دقیقه", None).unwrap();
        assert_eq!((p.values["start"].clone(), p.values["end"].clone()), (json!(25.0), json!(60.0)));
        let p = parse_intent("از اول تا ۱:۳۰", None).unwrap();
        assert_eq!((p.values["start"].clone(), p.values["end"].clone()), (json!(0.0), json!(90.0)));

        // "حجم" alone means size, but "حجم صدا" is volume.
        assert_eq!(widgets(&parse_intent("کم‌حجم کن برای واتساپ", None).unwrap()), vec![Compressor::ID]);
        assert_eq!(widgets(&parse_intent("حجم صدا رو نرمال کن", None).unwrap()), vec![Loudness::ID]);
        // Arabic letter forms and digits are normalized.
        assert_eq!(widgets(&parse_intent("كم حجم كن", None).unwrap()), vec![Compressor::ID]);
        assert_eq!(widgets(&parse_intent("عکس بگیر از ثانیه ٥", None).unwrap()), vec![FrameGrabber::ID]);
        // Plain Persian without a request is not guessed at.
        assert!(parse_intent("سلام حالت چطوره", None).is_err());
    }

    #[test]
    fn number_words_in_english() {
        let p = parse_intent("keep the first twenty five seconds", None).unwrap();
        assert_eq!(p.values["end"], json!(25.0));
        let p = parse_intent("only the bit between ten and twenty seconds", None).unwrap();
        assert_eq!((p.values["start"].clone(), p.values["end"].clone()), (json!(10.0), json!(20.0)));
        // "one" stays a word when no time is meant.
        assert!(parse_intent("make it one of a kind", None).is_err());
    }

    #[test]
    fn commands_in_both_languages() {
        assert_eq!(command_word("Run it!"), Some("run"));
        assert_eq!(command_word("اجرا کن"), Some("run"));
        assert_eq!(command_word("برگردان"), Some("undo"));
        assert_eq!(command_word("لغو"), Some("cancel"));
        assert_eq!(command_word("cut from 0:10"), None);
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
    fn only_the_first_minute_of_audio() {
        let r = parse_intent("extract audio form file only 1 min from start", None);
        println!("{r:?}");
        assert!(r.is_ok());
    }

    #[test]
    fn short_times() {
        assert_eq!(short_time(75.5), "1:15.5");
        assert_eq!(short_time(3723.0), "1:02:03");
        assert_eq!(short_time(9.0), "0:09");
    }
}
