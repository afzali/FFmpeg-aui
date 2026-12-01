//! Description of a media file, as reported by the provider's probe.

use serde::{Deserialize, Serialize};

use crate::graph::StreamKind;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MediaInfo {
    pub path: String,
    pub format: Option<String>,
    pub format_long: Option<String>,
    pub duration: Option<f64>,
    pub size: Option<u64>,
    pub bit_rate: Option<u64>,
    pub streams: Vec<StreamInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StreamInfo {
    /// Absolute stream index in the file.
    pub index: usize,
    pub kind: StreamKind,
    /// Index among streams of the same kind (what `0:v:N` refers to).
    pub kind_index: usize,
    pub codec: Option<String>,
    pub codec_long: Option<String>,
    pub profile: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub pix_fmt: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub channel_layout: Option<String>,
    pub bit_rate: Option<u64>,
    pub language: Option<String>,
    pub duration: Option<f64>,
    /// Cover art stored as a video stream (common in MP3/M4A).
    pub attached_pic: bool,
}

impl MediaInfo {
    pub fn main_video(&self) -> Option<&StreamInfo> {
        self.streams.iter().find(|s| s.kind == StreamKind::Video && !s.attached_pic)
    }

    pub fn main_audio(&self) -> Option<&StreamInfo> {
        self.streams.iter().find(|s| s.kind == StreamKind::Audio)
    }

    pub fn count(&self, kind: StreamKind) -> usize {
        self.streams.iter().filter(|s| s.kind == kind).count()
    }
}
