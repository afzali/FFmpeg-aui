//! Media graph IR.
//!
//! A [`Graph`] says *what* should happen: which inputs are read, which filters process
//! which streams, and how each output stream is encoded. The FFmpeg provider turns it
//! into a single `ffmpeg` invocation (`-filter_complex` + `-map`), so composed widgets
//! do not need intermediate files.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
    #[default]
    Other,
}

impl StreamKind {
    /// FFmpeg stream specifier letter.
    pub fn spec(self) -> &'static str {
        match self {
            StreamKind::Video => "v",
            StreamKind::Audio => "a",
            StreamKind::Subtitle => "s",
            StreamKind::Other => "d",
        }
    }
}

/// Where a stream comes from: an input file's stream or a filter's output pad.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Source {
    /// `index` counts streams of `kind` inside input `input` (FFmpeg's `0:v:0`).
    Input { input: usize, kind: StreamKind, index: usize },
    Node { node: usize, pad: usize },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Input {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seek: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FilterArg {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub value: String,
}

impl FilterArg {
    pub fn kv(key: impl Into<String>, value: impl ToString) -> Self {
        Self { key: Some(key.into()), value: value.to_string() }
    }
    pub fn pos(value: impl ToString) -> Self {
        Self { key: None, value: value.to_string() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FilterNode {
    pub filter: String,
    pub args: Vec<FilterArg>,
    pub inputs: Vec<Source>,
    pub outputs: Vec<StreamKind>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Codec {
    /// Let FFmpeg pick the container's default encoder.
    #[default]
    Auto,
    /// Stream copy: no decoding, no re-encoding. Only valid for unfiltered input streams.
    Copy,
    Encode {
        encoder: String,
        #[serde(default)]
        options: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OutStream {
    pub source: Source,
    pub kind: StreamKind,
    pub codec: Codec,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Output {
    pub path: String,
    pub streams: Vec<OutStream>,
    #[serde(default)]
    pub options: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Graph {
    pub inputs: Vec<Input>,
    pub nodes: Vec<FilterNode>,
    pub outputs: Vec<Output>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum GraphError {
    #[error("reference to missing input #{0}")]
    MissingInput(usize),
    #[error("reference to missing filter node #{0}")]
    MissingNode(usize),
    #[error("filter `{filter}` has no output pad {pad}")]
    MissingPad { filter: String, pad: usize },
    #[error("output pad {pad} of filter `{filter}` is used {uses} times; each filter output must be used exactly once")]
    PadUsage { filter: String, pad: usize, uses: usize },
    #[error("stream copy is impossible for a filtered stream (output `{0}`)")]
    CopyFiltered(String),
    #[error("output `{0}` has no streams")]
    EmptyOutput(String),
    #[error("the graph has no output")]
    NoOutput,
}

impl Graph {
    pub fn add_input(&mut self, path: impl Into<String>) -> usize {
        self.inputs.push(Input { path: path.into(), ..Default::default() });
        self.inputs.len() - 1
    }

    /// Adds a filter node and returns a [`Source`] for each of its output pads.
    pub fn add_filter(
        &mut self,
        filter: impl Into<String>,
        args: Vec<FilterArg>,
        inputs: Vec<Source>,
        outputs: Vec<StreamKind>,
    ) -> Vec<Source> {
        let node = self.nodes.len();
        let pads = outputs.len();
        self.nodes.push(FilterNode { filter: filter.into(), args, inputs, outputs });
        (0..pads).map(|pad| Source::Node { node, pad }).collect()
    }

    /// Structural checks that FFmpeg would otherwise report with cryptic errors.
    pub fn check(&self) -> Result<(), GraphError> {
        if self.outputs.is_empty() {
            return Err(GraphError::NoOutput);
        }
        let mut uses: Vec<Vec<usize>> = self.nodes.iter().map(|n| vec![0; n.outputs.len()]).collect();
        let mut visit = |src: &Source| -> Result<(), GraphError> {
            match *src {
                Source::Input { input, .. } => {
                    if input >= self.inputs.len() {
                        return Err(GraphError::MissingInput(input));
                    }
                }
                Source::Node { node, pad } => {
                    let n = self.nodes.get(node).ok_or(GraphError::MissingNode(node))?;
                    if pad >= n.outputs.len() {
                        return Err(GraphError::MissingPad { filter: n.filter.clone(), pad });
                    }
                    uses[node][pad] += 1;
                }
            }
            Ok(())
        };
        for node in &self.nodes {
            for src in &node.inputs {
                visit(src)?;
            }
        }
        for out in &self.outputs {
            if out.streams.is_empty() {
                return Err(GraphError::EmptyOutput(out.path.clone()));
            }
            for st in &out.streams {
                visit(&st.source)?;
                if st.codec == Codec::Copy && matches!(st.source, Source::Node { .. }) {
                    return Err(GraphError::CopyFiltered(out.path.clone()));
                }
            }
        }
        for (i, node) in self.nodes.iter().enumerate() {
            for (pad, &n) in uses[i].iter().enumerate() {
                if n != 1 {
                    return Err(GraphError::PadUsage { filter: node.filter.clone(), pad, uses: n });
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video_in() -> Source {
        Source::Input { input: 0, kind: StreamKind::Video, index: 0 }
    }

    #[test]
    fn copy_of_filtered_stream_is_rejected() {
        let mut g = Graph::default();
        g.add_input("a.mp4");
        let out = g.add_filter("scale", vec![FilterArg::pos(-2), FilterArg::pos(720)], vec![video_in()], vec![StreamKind::Video]);
        g.outputs.push(Output {
            path: "b.mp4".into(),
            streams: vec![OutStream { source: out[0].clone(), kind: StreamKind::Video, codec: Codec::Copy, optional: false }],
            options: vec![],
        });
        assert_eq!(g.check(), Err(GraphError::CopyFiltered("b.mp4".into())));
    }

    #[test]
    fn unused_pad_is_rejected() {
        let mut g = Graph::default();
        g.add_input("a.mp4");
        g.add_filter("split", vec![], vec![video_in()], vec![StreamKind::Video, StreamKind::Video]);
        g.outputs.push(Output {
            path: "b.mp4".into(),
            streams: vec![OutStream { source: Source::Node { node: 0, pad: 0 }, kind: StreamKind::Video, codec: Codec::Auto, optional: false }],
            options: vec![],
        });
        assert!(matches!(g.check(), Err(GraphError::PadUsage { pad: 1, uses: 0, .. })));
    }
}
