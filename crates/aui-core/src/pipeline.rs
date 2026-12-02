//! A single-input, single-output pipeline builder on top of the [`Graph`] IR.
//!
//! Each widget is a *stage* that edits the pipeline: it can change how the input is
//! read (seek), chain filters onto the current video/audio stream, drop streams and
//! state its codec wishes. A composed widget simply runs its stages in order on the
//! same pipeline, so the result is still one FFmpeg command.

use serde::Serialize;

use crate::graph::{Codec, FilterArg, Graph, GraphError, Input, OutStream, Output, Source, StreamKind};
use crate::media::MediaInfo;
use crate::runtime::WidgetError;
use crate::tf;

/// The result of planning: a checked graph plus anything the user should know.
#[derive(Debug, Clone, Serialize)]
pub struct Planned {
    pub graph: Graph,
    pub warnings: Vec<String>,
    pub expected_duration: Option<f64>,
}

#[derive(Debug, Clone)]
struct Track {
    source: Option<Source>,
    codec: Codec,
    filtered: bool,
}

impl Track {
    fn new(source: Option<Source>) -> Self {
        Self { source, codec: Codec::Auto, filtered: false }
    }
}

#[derive(Debug, Clone)]
pub struct Pipeline {
    pub graph: Graph,
    pub media: MediaInfo,
    video: Track,
    audio: Track,
    pub output_options: Vec<(String, String)>,
    pub expected_duration: Option<f64>,
    pub warnings: Vec<String>,
}

impl Pipeline {
    pub fn new(input_path: impl Into<String>, media: MediaInfo) -> Self {
        let mut graph = Graph::default();
        let input = graph.add_input(input_path);
        let video = media
            .main_video()
            .map(|s| Source::Input { input, kind: StreamKind::Video, index: s.kind_index });
        let audio = media
            .main_audio()
            .map(|s| Source::Input { input, kind: StreamKind::Audio, index: s.kind_index });
        let expected_duration = media.duration;
        Self {
            graph,
            media,
            video: Track::new(video),
            audio: Track::new(audio),
            output_options: Vec::new(),
            expected_duration,
            warnings: Vec::new(),
        }
    }

    pub fn input(&mut self) -> &mut Input {
        &mut self.graph.inputs[0]
    }

    fn track(&mut self, kind: StreamKind) -> &mut Track {
        match kind {
            StreamKind::Audio => &mut self.audio,
            _ => &mut self.video,
        }
    }

    pub fn has(&self, kind: StreamKind) -> bool {
        match kind {
            StreamKind::Video => self.video.source.is_some(),
            StreamKind::Audio => self.audio.source.is_some(),
            _ => false,
        }
    }

    /// Chains a one-in/one-out filter onto the current stream of `kind`.
    pub fn filter(&mut self, kind: StreamKind, filter: &str, args: Vec<FilterArg>) -> Result<(), WidgetError> {
        let src = self
            .track(kind)
            .source
            .clone()
            .ok_or_else(|| WidgetError::Plan(tf!("filter `{1}` needs a {2} stream, but there is none", filter, format!("{kind:?}").to_lowercase())))?;
        let out = self.graph.add_filter(filter, args, vec![src], vec![kind]);
        let track = self.track(kind);
        track.source = out.into_iter().next();
        track.filtered = true;
        Ok(())
    }

    /// Replaces the current stream of `kind` with a sub-graph built by `f` (for
    /// multi-pad chains such as palette generation). `f` must consume its input.
    pub fn map_stream(
        &mut self,
        kind: StreamKind,
        f: impl FnOnce(&mut Graph, Source) -> Result<Source, WidgetError>,
    ) -> Result<(), WidgetError> {
        let src = self
            .track(kind)
            .source
            .clone()
            .ok_or_else(|| WidgetError::Plan(tf!("this needs a {1} stream, but there is none", format!("{kind:?}").to_lowercase())))?;
        let out = f(&mut self.graph, src)?;
        let track = self.track(kind);
        track.source = Some(out);
        track.filtered = true;
        Ok(())
    }

    pub fn video_filter(&mut self, filter: &str, args: Vec<FilterArg>) -> Result<(), WidgetError> {
        self.filter(StreamKind::Video, filter, args)
    }

    pub fn audio_filter(&mut self, filter: &str, args: Vec<FilterArg>) -> Result<(), WidgetError> {
        self.filter(StreamKind::Audio, filter, args)
    }

    pub fn drop_stream(&mut self, kind: StreamKind) {
        let track = self.track(kind);
        let filtered = track.filtered;
        let Some(src) = track.source.take() else { return };
        if filtered {
            // Every filter output pad must be consumed, so send it to a sink.
            let sink = if kind == StreamKind::Audio { "anullsink" } else { "nullsink" };
            self.graph.add_filter(sink, vec![], vec![src], vec![]);
        }
    }

    /// Asks for stream copy. Ignored (with a warning) if an earlier stage chose an encoder.
    pub fn request_copy(&mut self, kind: StreamKind) {
        let track = self.track(kind);
        match track.codec {
            Codec::Encode { .. } => {
                let msg = tf!("stream copy for {1} ignored: an earlier step re-encodes it", format!("{kind:?}").to_lowercase());
                self.warnings.push(msg);
            }
            _ => track.codec = Codec::Copy,
        }
    }

    /// Chooses an encoder. Later stages win over earlier copy requests.
    pub fn set_encoder(&mut self, kind: StreamKind, encoder: &str, options: Vec<(String, String)>) {
        self.track(kind).codec = Codec::Encode { encoder: encoder.to_string(), options };
    }

    pub fn output_option(&mut self, key: &str, value: &str) {
        self.output_options.retain(|(k, _)| k != key);
        self.output_options.push((key.to_string(), value.to_string()));
    }

    /// Resolves codec conflicts, attaches the output and checks the graph.
    pub fn finish(mut self, output: impl Into<String>) -> Result<Planned, GraphError> {
        let output = output.into();
        let mut streams = Vec::new();
        for (kind, mut track) in [(StreamKind::Video, self.video.clone()), (StreamKind::Audio, self.audio.clone())] {
            let Some(source) = track.source.take() else { continue };
            if track.codec == Codec::Copy && track.filtered {
                self.warnings.push(tf!(
                    "{1} is filtered, so it cannot be stream-copied; it will be re-encoded",
                    format!("{kind:?}").to_lowercase()
                ));
                track.codec = Codec::Auto;
            }
            streams.push(OutStream { source, kind, codec: track.codec, optional: false });
        }
        self.graph.outputs.push(Output { path: output, streams, options: self.output_options });
        self.graph.check()?;
        Ok(Planned { graph: self.graph, warnings: self.warnings, expected_duration: self.expected_duration })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::StreamInfo;

    fn media() -> MediaInfo {
        MediaInfo {
            path: "in.mp4".into(),
            duration: Some(60.0),
            streams: vec![
                StreamInfo { index: 0, kind: StreamKind::Video, height: Some(1080), ..Default::default() },
                StreamInfo { index: 1, kind: StreamKind::Audio, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn copy_then_filter_falls_back_to_encode() {
        let mut p = Pipeline::new("in.mp4", media());
        p.request_copy(StreamKind::Video);
        p.request_copy(StreamKind::Audio);
        p.video_filter("scale", vec![FilterArg::pos(-2), FilterArg::pos(720)]).unwrap();
        let planned = p.finish("out.mp4").unwrap();
        let out = &planned.graph.outputs[0];
        assert_eq!(out.streams[0].codec, Codec::Auto);
        assert_eq!(out.streams[1].codec, Codec::Copy);
        assert_eq!(planned.warnings.len(), 1);
    }

    #[test]
    fn encoder_wins_over_later_copy() {
        let mut p = Pipeline::new("in.mp4", media());
        p.set_encoder(StreamKind::Video, "libx264", vec![]);
        p.request_copy(StreamKind::Video);
        let planned = p.finish("out.mp4").unwrap();
        assert!(matches!(planned.graph.outputs[0].streams[0].codec, Codec::Encode { .. }));
    }
}
