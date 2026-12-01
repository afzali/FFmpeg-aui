//! Media probing with ffprobe.

use std::collections::HashMap;

use aui_core::graph::StreamKind;
use aui_core::media::{MediaInfo, StreamInfo};
use serde_json::Value;

use crate::{Ffmpeg, FfmpegError};

impl Ffmpeg {
    pub fn probe(&self, path: &str) -> Result<MediaInfo, FfmpegError> {
        if !std::path::Path::new(path).is_file() {
            return Err(FfmpegError::Probe(format!("file not found: {path}")));
        }
        let out = self
            .cmd(&self.ffprobe)
            .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
            .arg(path)
            .output()?;
        if !out.status.success() {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(FfmpegError::Probe(if msg.is_empty() { "not a readable media file".into() } else { msg }));
        }
        let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| FfmpegError::Parse(e.to_string()))?;
        Ok(parse_probe(path, &v))
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_str().and_then(|s| s.parse().ok()).or_else(|| v.as_f64())
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty() && *s != "unknown").map(str::to_string)
}

fn rate(v: &Value) -> Option<f64> {
    let s = v.as_str()?;
    let (n, d) = s.split_once('/')?;
    let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
    (d != 0.0 && n > 0.0).then(|| n / d)
}

/// Converts `ffprobe -print_format json -show_format -show_streams` output.
pub fn parse_probe(path: &str, v: &Value) -> MediaInfo {
    let fmt = &v["format"];
    let mut counters: HashMap<StreamKind, usize> = HashMap::new();
    let streams = v["streams"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(i, s)| {
                    let kind = match s["codec_type"].as_str() {
                        Some("video") => StreamKind::Video,
                        Some("audio") => StreamKind::Audio,
                        Some("subtitle") => StreamKind::Subtitle,
                        _ => StreamKind::Other,
                    };
                    let counter = counters.entry(kind).or_insert(0);
                    let kind_index = *counter;
                    *counter += 1;
                    StreamInfo {
                        index: s["index"].as_u64().map(|x| x as usize).unwrap_or(i),
                        kind,
                        kind_index,
                        codec: text(&s["codec_name"]),
                        codec_long: text(&s["codec_long_name"]),
                        profile: text(&s["profile"]),
                        width: s["width"].as_u64().map(|x| x as u32),
                        height: s["height"].as_u64().map(|x| x as u32),
                        fps: rate(&s["avg_frame_rate"]).or_else(|| rate(&s["r_frame_rate"])),
                        pix_fmt: text(&s["pix_fmt"]),
                        sample_rate: num(&s["sample_rate"]).map(|x| x as u32),
                        channels: s["channels"].as_u64().map(|x| x as u32),
                        channel_layout: text(&s["channel_layout"]),
                        bit_rate: num(&s["bit_rate"]).map(|x| x as u64),
                        language: text(&s["tags"]["language"]),
                        duration: num(&s["duration"]),
                        attached_pic: s["disposition"]["attached_pic"].as_i64() == Some(1),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    MediaInfo {
        path: path.to_string(),
        format: text(&fmt["format_name"]),
        format_long: text(&fmt["format_long_name"]),
        duration: num(&fmt["duration"]),
        size: num(&fmt["size"]).map(|x| x as u64),
        bit_rate: num(&fmt["bit_rate"]).map(|x| x as u64),
        streams,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_streams_and_cover_art() {
        let v = json!({
            "streams": [
                {"index": 0, "codec_type": "audio", "codec_name": "mp3", "sample_rate": "44100", "channels": 2},
                {"index": 1, "codec_type": "video", "codec_name": "mjpeg", "disposition": {"attached_pic": 1}},
            ],
            "format": {"format_name": "mp3", "duration": "12.5", "size": "1000"}
        });
        let m = parse_probe("a.mp3", &v);
        assert_eq!(m.duration, Some(12.5));
        assert!(m.main_video().is_none());
        assert_eq!(m.main_audio().unwrap().sample_rate, Some(44100));
    }
}
