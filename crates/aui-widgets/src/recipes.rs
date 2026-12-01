//! Recipes: a tool plus its settings, without the files. Every finished job is recorded
//! as a recent recipe; the user can pin one as a button and reuse it on new files —
//! no AI involved.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::intent::{summarize, Plan, ToolRef};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recipe {
    pub id: u64,
    pub name: String,
    pub tool: ToolRef,
    pub values: Map<String, Value>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub last_used: u64,
}

impl Recipe {
    pub fn plan(&self) -> Plan {
        Plan { tool: self.tool.clone(), values: self.values.clone(), summary: summarize(&self.tool, &self.values) }
    }
}

#[derive(Debug, Default)]
pub struct RecipeBook {
    path: Option<PathBuf>,
    pub recipes: Vec<Recipe>,
}

const MAX_RECENT: usize = 8;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Drops files and empty values, so equal settings compare equal.
pub fn settings_only(state: &Map<String, Value>) -> Map<String, Value> {
    state
        .iter()
        .filter(|(k, v)| k.as_str() != "input" && k.as_str() != "output" && !v.is_null())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

impl RecipeBook {
    pub fn load(path: Option<PathBuf>) -> Self {
        let recipes = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Self { path, recipes }
    }

    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(&self.recipes) {
            let _ = std::fs::write(path, text);
        }
    }

    /// Records a finished job; returns the recipe id.
    pub fn record(&mut self, tool: &ToolRef, state: &Map<String, Value>) -> u64 {
        let values = settings_only(state);
        let t = now();
        if let Some(r) = self.recipes.iter_mut().find(|r| &r.tool == tool && r.values == values) {
            r.last_used = t;
            let id = r.id;
            self.save();
            return id;
        }
        let id = self.recipes.iter().map(|r| r.id).max().unwrap_or(0) + 1;
        self.recipes.push(Recipe { id, name: summarize(tool, &values), tool: tool.clone(), values, pinned: false, last_used: t });
        let mut recent: Vec<(u64, u64)> = self.recipes.iter().filter(|r| !r.pinned).map(|r| (r.last_used, r.id)).collect();
        recent.sort_unstable_by(|a, b| b.cmp(a));
        let keep: Vec<u64> = recent.iter().take(MAX_RECENT).map(|x| x.1).collect();
        self.recipes.retain(|r| r.pinned || keep.contains(&r.id));
        self.save();
        id
    }

    pub fn pin(&mut self, id: u64, name: Option<String>) {
        if let Some(r) = self.recipes.iter_mut().find(|r| r.id == id) {
            r.pinned = true;
            if let Some(n) = name.filter(|n| !n.trim().is_empty()) {
                r.name = n;
            }
        }
        self.save();
    }

    pub fn remove(&mut self, id: u64) {
        self.recipes.retain(|r| r.id != id);
        self.save();
    }

    pub fn get(&self, id: u64) -> Option<&Recipe> {
        self.recipes.iter().find(|r| r.id == id)
    }

    pub fn pinned(&self) -> Vec<&Recipe> {
        self.recipes.iter().filter(|r| r.pinned).collect()
    }

    pub fn recent(&self, n: usize) -> Vec<&Recipe> {
        let mut v: Vec<&Recipe> = self.recipes.iter().filter(|r| !r.pinned).collect();
        v.sort_by(|a, b| b.last_used.cmp(&a.last_used));
        v.truncate(n);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn record_dedupes_and_pins() {
        let mut book = RecipeBook::default();
        let tool = ToolRef::Widget { id: crate::compressor::Compressor::ID.into() };
        let mut state = Map::new();
        state.insert("input".into(), json!("a.mp4"));
        state.insert("quality".into(), json!("small"));
        let a = book.record(&tool, &state);
        state.insert("input".into(), json!("b.mp4"));
        let b = book.record(&tool, &state);
        assert_eq!(a, b);
        assert_eq!(book.recent(5).len(), 1);
        book.pin(a, Some("Small for chat".into()));
        assert_eq!(book.pinned()[0].name, "Small for chat");
        assert!(book.recent(5).is_empty());
    }
}
