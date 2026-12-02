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

#[cfg(test)]
mod i18n_tests {
    use aui_core::i18n::{has_translation, tr_label};

    /// Everything a tool shows on screen has a Persian translation: its name and
    /// description, parameter labels and hints, and the options of choices.
    #[test]
    fn manifest_text_is_translated() {
        let registry = crate::Registry::new(None);
        let mut missing = Vec::new();
        let mut check = |what: &str, s: &str| {
            // Composite labels join parts with " · ": each part has its own entry.
            let parts: Vec<&str> = s.split(" · ").collect();
            if !s.is_empty() && !parts.iter().all(|p| has_translation(p)) {
                missing.push(format!("{what}: {s}"));
            }
        };
        for m in registry.native_manifests() {
            check("tool", &m.name);
            check("description", &m.description);
            for p in &m.params {
                check("label", &p.label);
                check("hint", &p.description);
                if let aui_core::ParamKind::Choice { options } = &p.kind {
                    for o in options {
                        check("option", &o.label);
                    }
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "{} untranslated manifest strings:\n{}", missing.len(), missing.join("\n"));
        let _ = tr_label("x");
    }
}

pub use intent::{parse_intent, suggest, summarize, Plan, Suggestion, ToolRef};
pub use recipes::{Recipe, RecipeBook};
pub use registry::{Registry, RegistryError, WidgetSummary};
pub use session::{Job, PlanResult, Session, SessionError};
