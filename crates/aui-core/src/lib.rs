//! Core of ffmpeg-aui.
//!
//! Everything here is independent of how FFmpeg is invoked:
//!
//! * [`param`] / [`manifest`]: the widget contract (parameters, actions, views).
//! * [`runtime`]: the command bus. Human (GUI), AI (tool calls) and Code (CLI/scripts)
//!   all change a widget through the same [`runtime::Command`].
//! * [`graph`] / [`pipeline`]: the media graph IR. Widgets describe *what* to do as a
//!   graph of filters and streams; the FFmpeg provider compiles it into one command.

pub mod graph;
pub mod i18n;
pub mod manifest;
pub mod media;
pub mod param;
pub mod pipeline;
pub mod runtime;
pub mod time;

pub use graph::{Codec, FilterArg, Graph, GraphError, Source, StreamKind};
pub use manifest::{ActionSpec, Layout, Manifest, ViewSpec};
pub use media::{MediaInfo, StreamInfo};
pub use param::{ChoiceOption, MediaKind, ParamKind, ParamSpec};
pub use pipeline::{Pipeline, Planned};
pub use runtime::{Command, Fix, Issue, Origin, Severity, State, WidgetError, WidgetInstance, WidgetLogic};
