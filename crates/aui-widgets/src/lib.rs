//! Widget library for ffmpeg-aui.
//!
//! * Native widgets: hand-designed ([`cutter`], [`compressor`], [`audio_extract`], [`converter`]).
//! * Generated widgets: built at runtime from FFmpeg's own filter help ([`generated`]).
//! * Composite widgets: several widgets chained into one, saved as JSON ([`composite`]).
//!
//! [`Session`] is the single entry point used by the GUI, the CLI and AI agents.

pub mod audio_extract;
pub mod basics;
pub mod common;
pub mod composite;
pub mod compressor;
pub mod converter;
pub mod cutter;
pub mod generated;
pub mod intent;
pub mod llm;
pub mod recipes;
pub mod registry;
pub mod session;

pub use intent::{parse_intent, suggest, summarize, Plan, Suggestion, ToolRef};
pub use recipes::{Recipe, RecipeBook};
pub use registry::{Registry, RegistryError, WidgetSummary};
pub use session::{Job, PlanResult, Session, SessionError};
