//! Compiles the media graph IR into FFmpeg arguments.

use aui_core::graph::{Codec, Graph, Source};
use aui_core::time::format_seconds_arg;

/// Arguments for `ffmpeg` (without the program name and without progress flags).
pub fn compile(graph: &Graph) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    for input in &graph.inputs {
        if let Some(s) = input.seek {
            args.extend(["-ss".into(), format_seconds_arg(s)]);
        }
        if let Some(t) = input.to {
            args.extend(["-to".into(), format_seconds_arg(t)]);
        }
        for (k, v) in &input.options {
            args.extend([format!("-{k}"), v.clone()]);
        }
        args.extend(["-i".into(), input.path.clone()]);
    }
    if !graph.nodes.is_empty() {
        args.extend(["-filter_complex".into(), filter_complex(graph)]);
    }
    for out in &graph.outputs {
        for (i, st) in out.streams.iter().enumerate() {
            args.extend(["-map".into(), map_spec(&st.source, st.optional)]);
            match &st.codec {
                Codec::Auto => {}
                Codec::Copy => args.extend([format!("-c:{i}"), "copy".into()]),
                Codec::Encode { encoder, options } => {
                    args.extend([format!("-c:{i}"), encoder.clone()]);
                    for (k, v) in options {
                        args.extend([format!("-{k}:{i}"), v.clone()]);
                    }
                }
            }
        }
        for (k, v) in &out.options {
            args.extend([format!("-{k}"), v.clone()]);
        }
        args.push(out.path.clone());
    }
    args
}

fn pad_label(node: usize, pad: usize) -> String {
    format!("n{node}p{pad}")
}

fn stream_label(src: &Source) -> String {
    match src {
        Source::Input { input, kind, index } => format!("{input}:{}:{index}", kind.spec()),
        Source::Node { node, pad } => pad_label(*node, *pad),
    }
}

fn map_spec(src: &Source, optional: bool) -> String {
    match src {
        Source::Input { .. } => format!("{}{}", stream_label(src), if optional { "?" } else { "" }),
        Source::Node { .. } => format!("[{}]", stream_label(src)),
    }
}

fn filter_complex(graph: &Graph) -> String {
    graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let mut s: String = n.inputs.iter().map(|src| format!("[{}]", stream_label(src))).collect();
            s.push_str(&n.filter);
            if !n.args.is_empty() {
                s.push('=');
                let args: Vec<String> = n
                    .args
                    .iter()
                    .map(|a| match &a.key {
                        Some(k) => format!("{k}={}", escape_filter_value(&a.value)),
                        None => escape_filter_value(&a.value),
                    })
                    .collect();
                s.push_str(&args.join(":"));
            }
            for pad in 0..n.outputs.len() {
                s.push_str(&format!("[{}]", pad_label(i, pad)));
            }
            s
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// Two-level escaping from the FFmpeg filters documentation: first the option value,
/// then the filtergraph description.
pub fn escape_filter_value(v: &str) -> String {
    let mut l1 = String::with_capacity(v.len());
    for c in v.chars() {
        if matches!(c, '\\' | '\'' | ':') {
            l1.push('\\');
        }
        l1.push(c);
    }
    let mut l2 = String::with_capacity(l1.len());
    for c in l1.chars() {
        if matches!(c, '\\' | '\'' | '[' | ']' | ',' | ';') {
            l2.push('\\');
        }
        l2.push(c);
    }
    l2
}

/// A copy-pasteable command line for display (not used for execution).
pub fn display_command(args: &[String]) -> String {
    let mut out = String::from("ffmpeg -y");
    for a in args {
        out.push(' ');
        let needs_quotes = a.is_empty() || a.chars().any(|c| c.is_whitespace() || "\"'[];,&|<>()^%!$`".contains(c));
        if needs_quotes {
            out.push('"');
            out.push_str(&a.replace('"', "\\\""));
            out.push('"');
        } else {
            out.push_str(a);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aui_core::graph::{FilterArg, StreamKind};
    use aui_core::media::{MediaInfo, StreamInfo};
    use aui_core::pipeline::Pipeline;

    fn media() -> MediaInfo {
        MediaInfo {
            path: "in.mp4".into(),
            duration: Some(100.0),
            streams: vec![
                StreamInfo { index: 0, kind: StreamKind::Video, height: Some(1080), ..Default::default() },
                StreamInfo { index: 1, kind: StreamKind::Audio, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn stream_copy_cut() {
        let mut p = Pipeline::new("in.mp4", media());
        p.input().seek = Some(10.0);
        p.input().to = Some(20.5);
        p.request_copy(StreamKind::Video);
        p.request_copy(StreamKind::Audio);
        let planned = p.finish("out.mp4").unwrap();
        assert_eq!(
            compile(&planned.graph).join(" "),
            "-ss 10 -to 20.5 -i in.mp4 -map 0:v:0 -c:0 copy -map 0:a:0 -c:1 copy out.mp4"
        );
    }

    #[test]
    fn filtered_and_encoded() {
        let mut p = Pipeline::new("in.mp4", media());
        p.video_filter("scale", vec![FilterArg::pos(-2), FilterArg::pos(720)]).unwrap();
        p.set_encoder(StreamKind::Video, "libx264", vec![("crf".into(), "23".into())]);
        p.set_encoder(StreamKind::Audio, "aac", vec![("b".into(), "128k".into())]);
        let planned = p.finish("out.mp4").unwrap();
        assert_eq!(
            compile(&planned.graph).join(" "),
            "-i in.mp4 -filter_complex [0:v:0]scale=-2:720[n0p0] -map [n0p0] -c:0 libx264 -crf:0 23 -map 0:a:0 -c:1 aac -b:1 128k out.mp4"
        );
    }

    #[test]
    fn escaping() {
        assert_eq!(escape_filter_value("min(iw,640)"), "min(iw\\,640)");
        assert_eq!(escape_filter_value("C:\\a.srt"), "C\\\\:\\\\\\\\a.srt");
        assert_eq!(escape_filter_value("1.5"), "1.5");
    }
}
