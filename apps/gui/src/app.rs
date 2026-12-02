//! The conversation and everything it drives. One `App` lives on the UI thread; job
//! threads report back through `with_app` on the event loop.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use aui_core::graph::StreamKind;
use aui_core::media::MediaInfo;
use aui_core::runtime::{Command, Origin, Severity};
use aui_ffmpeg::{install, Ffmpeg, FfmpegError, Progress};
use aui_widgets::intent::short_time;
use aui_widgets::recipes::settings_only;
use aui_widgets::{parse_intent, suggest, summarize, Job, Plan, RecipeBook, Registry, Session, Suggestion, ToolRef};
use serde_json::{json, Map, Value};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::rows;
use crate::theme;
use crate::{AppWindow, Chip, Ctl, Msg, Row};

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
}

pub fn set_app(app: Rc<RefCell<App>>) {
    APP.with(|a| *a.borrow_mut() = Some(app));
}

/// Runs `f` on the app if it is not already borrowed (re-entrant calls are dropped).
pub fn with_app(f: impl FnOnce(&mut App)) {
    APP.with(|a| {
        if let Some(app) = a.borrow().as_ref() {
            match app.try_borrow_mut() {
                Ok(mut app) => f(&mut app),
                Err(_) => eprintln!("ffmpeg-aui: busy, event skipped"),
            }
        }
    });
}

struct Active {
    tool: ToolRef,
    session: Session,
    live: HashSet<String>,
    stage: bool,
    visual: bool,
}

struct Last {
    recipe: u64,
    output: String,
    plan: Plan,
}

/// Rows whose items are kept as stable models, so typing never rebuilds a field.
struct RowStore {
    rows: Rc<VecModel<Row>>,
    items: Vec<Rc<VecModel<Ctl>>>,
}

impl RowStore {
    fn new() -> Self {
        Self { rows: Rc::new(VecModel::default()), items: Vec::new() }
    }

    fn same_shape(&self, new: &[Vec<Ctl>]) -> bool {
        self.items.len() == new.len()
            && self.items.iter().zip(new).all(|(m, r)| {
                m.row_count() == r.len()
                    && (0..r.len()).all(|i| m.row_data(i).is_some_and(|c| c.kind == r[i].kind && c.id == r[i].id))
            })
    }

    fn sync(&mut self, new: Vec<Vec<Ctl>>) {
        if self.same_shape(&new) {
            for (m, r) in self.items.iter().zip(new) {
                for (i, c) in r.into_iter().enumerate() {
                    let old = m.row_data(i).unwrap_or_default();
                    let differs = old.value != c.value
                        || old.num != c.num
                        || old.num2 != c.num2
                        || old.total != c.total
                        || old.flag != c.flag
                        || old.index != c.index
                        || old.issue != c.issue
                        || old.live != c.live
                        || old.hint != c.hint
                        || old.label != c.label;
                    if differs {
                        m.set_row_data(i, c);
                    }
                }
            }
            return;
        }
        self.items = new.into_iter().map(|r| Rc::new(VecModel::from(r))).collect();
        let rows: Vec<Row> = self.items.iter().map(|m| Row { items: ModelRc::from(m.clone()) }).collect();
        self.rows.set_vec(rows);
    }
}

pub struct App {
    ui: slint::Weak<AppWindow>,
    /// None until FFmpeg is found or downloaded.
    ffmpeg: Option<Ffmpeg>,
    releases: Vec<install::Release>,
    installing: Option<usize>,
    waiting_files: Vec<PathBuf>,
    #[cfg(feature = "voice")]
    voice_models: Option<Arc<tinyasr::Models>>,
    #[cfg(feature = "voice")]
    recorder: Option<crate::voice::Recorder>,
    #[cfg(feature = "voice")]
    voice_download: Option<usize>,
    registry: Registry,
    recipes: RecipeBook,
    files: Vec<MediaInfo>,
    messages: Rc<VecModel<Msg>>,
    active: Option<Active>,
    suggestions: Vec<Suggestion>,
    pending: Option<Plan>,
    last: Option<Last>,
    accent: usize,
    cancel: Arc<AtomicBool>,
    busy: bool,
    scroll: i32,
    thumbs: u32,
    left: RowStore,
    right: RowStore,
    preview_timer: Timer,
    live_timer: Timer,
}

fn chip(id: impl Into<SharedString>, label: impl Into<SharedString>, icon: &str) -> Chip {
    Chip { id: id.into(), label: label.into(), icon: icon.into() }
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn human_size(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", b / 1e3)
    }
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).to_string()
}

fn quality_name(h: u32) -> String {
    match h {
        h if h >= 2160 => "4K".into(),
        h if h >= 1440 => "1440p".into(),
        h if h >= 1080 => "Full HD".into(),
        h if h >= 720 => "HD".into(),
        h => format!("{h}p"),
    }
}

/// ("2:30 · 3840×2160 · HEVC · 1.4 GB", "A 4K video, 2:30 long, 1.4 GB.")
fn describe(m: &MediaInfo) -> (String, String) {
    let dur = m.duration.map(short_time);
    let size = m.size.map(human_size);
    let mut meta = Vec::new();
    meta.extend(dur.clone());
    let sentence = if let Some(v) = m.main_video() {
        if let (Some(w), Some(h)) = (v.width, v.height) {
            meta.push(format!("{w}×{h}"));
        }
        meta.extend(v.codec.as_ref().map(|c| c.to_uppercase()));
        let q = v.height.map(quality_name).unwrap_or_else(|| "video".into());
        format!(
            "A {q} video{}{}.",
            dur.as_ref().map(|d| format!(", {d} long")).unwrap_or_default(),
            size.as_ref().map(|s| format!(", {s}")).unwrap_or_default()
        )
    } else if let Some(a) = m.main_audio() {
        meta.extend(a.codec.as_ref().map(|c| c.to_uppercase()));
        format!(
            "An audio file{}{}.",
            dur.as_ref().map(|d| format!(", {d} long")).unwrap_or_default(),
            size.as_ref().map(|s| format!(", {s}")).unwrap_or_default()
        )
    } else {
        "A file I can read, but it has no audio or video.".into()
    };
    meta.extend(size);
    (meta.join(" · "), sentence)
}

/// Opens the folder that holds `path`, with the file selected where the OS supports it.
fn reveal(path: &str) {
    let full = std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer only understands `/select,"C:\a b\c.mp3"`. Passing it through `.arg()`
        // quotes the whole argument when the path has spaces, and Explorer then falls back
        // to the Documents folder.
        let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", full.display())).spawn();
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(&full).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(full.parent().unwrap_or(Path::new("."))).spawn();
}

fn prefs_path() -> Option<PathBuf> {
    Registry::config_dir().map(|d| d.join("prefs.json"))
}

impl App {
    pub fn new(ui: &AppWindow, ffmpeg: Option<Ffmpeg>) -> Self {
        let recipes = RecipeBook::load(Registry::config_dir().map(|d| d.join("recipes.json")));
        let accent = prefs_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["accent"].as_u64())
            .unwrap_or(0) as usize;
        let app = Self {
            ui: ui.as_weak(),
            registry: Registry::new(ffmpeg.clone()),
            ffmpeg,
            releases: Vec::new(),
            installing: None,
            waiting_files: Vec::new(),
            #[cfg(feature = "voice")]
            voice_models: None,
            #[cfg(feature = "voice")]
            recorder: None,
            #[cfg(feature = "voice")]
            voice_download: None,
            recipes,
            files: Vec::new(),
            messages: Rc::new(VecModel::default()),
            active: None,
            suggestions: Vec::new(),
            pending: None,
            last: None,
            accent,
            cancel: Arc::new(AtomicBool::new(false)),
            busy: false,
            scroll: 0,
            thumbs: 0,
            left: RowStore::new(),
            right: RowStore::new(),
            preview_timer: Timer::default(),
            live_timer: Timer::default(),
        };
        ui.set_messages(ModelRc::from(app.messages.clone()));
        ui.set_w_left(ModelRc::from(app.left.rows.clone()));
        ui.set_w_right(ModelRc::from(app.right.rows.clone()));
        theme::apply(ui, accent);
        app.refresh_recipes();
        app
    }

    fn ui(&self) -> Option<AppWindow> {
        self.ui.upgrade()
    }

    // ------------------------------------------------------------ conversation

    fn push(&mut self, msg: Msg) {
        self.messages.push(msg);
        self.scroll_to_end();
    }

    fn say(&mut self, text: &str, chips: Vec<Chip>) {
        let (a, b) = if chips.len() > 4 { (chips[..4].to_vec(), chips[4..].to_vec()) } else { (chips, Vec::new()) };
        self.push(Msg { kind: "app".into(), text: text.into(), chips: model(a), chips2: model(b), ..Default::default() });
    }

    fn note(&mut self, text: &str) {
        self.push(Msg { kind: "note".into(), text: text.into(), ..Default::default() });
    }

    fn user(&mut self, text: &str) {
        self.push(Msg { kind: "user".into(), text: text.into(), ..Default::default() });
    }

    fn scroll_to_end(&mut self) {
        self.scroll += 1;
        let token = self.scroll;
        let ui = self.ui.clone();
        // Let the layout grow first, then scroll.
        Timer::single_shot(Duration::from_millis(40), move || {
            if let Some(ui) = ui.upgrade() {
                ui.set_scroll_token(token);
            }
        });
    }

    fn refresh_recipes(&self) {
        let Some(ui) = self.ui() else { return };
        let mut chips: Vec<Chip> = self.recipes.pinned().iter().map(|r| chip(format!("r:{}", r.id), r.name.clone(), "star")).collect();
        chips.extend(self.recipes.recent(2).iter().map(|r| chip(format!("r:{}", r.id), r.name.clone(), "clock")));
        chips.truncate(5);
        ui.set_recipes(model(chips));
    }

    fn refresh_composer(&self) {
        let Some(ui) = self.ui() else { return };
        let attached = match self.files.as_slice() {
            [] => String::new(),
            [one] => file_name(&one.path),
            many => format!("{} files", many.len()),
        };
        ui.set_attached(attached.into());
        let placeholder = if self.active.is_some() {
            "Change anything: “end at 1:30”, “smaller”, “undo”"
        } else if self.files.is_empty() {
            "Drop a file, then say what you want"
        } else {
            "What should I do? “cut 0:15 to 1:25 and make it 720p”"
        };
        ui.set_placeholder(placeholder.into());
    }

    // ------------------------------------------------------------ files

    pub fn add_files(&mut self, paths: Vec<PathBuf>) {
        let Some(ff) = self.ffmpeg.clone() else {
            self.waiting_files.extend(paths);
            self.say("I need FFmpeg to open files. Download it first; it's one click and I'll open your files right after.", self.ffmpeg_chips());
            return;
        };
        let mut added = Vec::new();
        for p in paths {
            let path = p.display().to_string();
            match ff.probe(&path) {
                Ok(info) => {
                    let (meta, _) = describe(&info);
                    let thumb = self.thumbnail(&info);
                    self.push(Msg {
                        kind: "file".into(),
                        text: file_name(&path).into(),
                        sub: meta.into(),
                        has_thumb: thumb.is_some(),
                        thumb: thumb.unwrap_or_default(),
                        ..Default::default()
                    });
                    added.push(info);
                }
                Err(e) => self.note(&format!("I can't read {}: {e}", file_name(&path))),
            }
        }
        if added.is_empty() {
            return;
        }
        if self.active.is_none() {
            self.files.clear();
        }
        self.files.extend(added);
        self.refresh_composer();

        if let Some(plan) = self.pending.take() {
            self.open_plan(plan);
            return;
        }
        if let Some(a) = self.active.as_mut() {
            let first = self.files[0].path.clone();
            let _ = a.session.apply(&Command::set("input", first));
            self.refresh_widget();
            self.schedule_preview();
            return;
        }
        self.suggestions = suggest(&self.files);
        let chips: Vec<Chip> = self
            .suggestions
            .iter()
            .enumerate()
            .map(|(i, s)| chip(format!("s:{i}"), s.title.clone(), s.icon))
            .collect();
        let text = if self.files.len() == 1 {
            format!("{} What should we do with it?", describe(&self.files[0]).1)
        } else {
            format!("{} files. Whatever you pick runs on each of them.", self.files.len())
        };
        self.say(&text, chips);
    }

    fn thumbnail(&mut self, m: &MediaInfo) -> Option<Image> {
        m.main_video()?;
        let dir = std::env::temp_dir().join("ffmpeg-aui");
        std::fs::create_dir_all(&dir).ok()?;
        self.thumbs += 1;
        let out = dir.join(format!("thumb-{}-{}.png", std::process::id(), self.thumbs));
        let t = m.duration.map(|d| (d * 0.1).min(5.0)).unwrap_or(0.0);
        self.ffmpeg.as_ref()?.extract_frame(&m.path, t, 320, &out).ok()?;
        Image::load_from_path(&out).ok()
    }

    pub fn browse_files(&mut self) {
        if let Some(paths) = rfd::FileDialog::new().pick_files() {
            self.add_files(paths);
        }
    }

    // ------------------------------------------------------------ tools

    fn open_plan(&mut self, plan: Plan) {
        let logic = match self.registry.load_tool(&plan.tool) {
            Ok(l) => l,
            Err(e) => return self.say(&format!("I couldn't open that tool: {e}"), vec![]),
        };
        let Some(ff) = self.ffmpeg.clone() else {
            self.pending = Some(plan);
            return self.say("I need FFmpeg for that. Download it first; it's one click.", self.ffmpeg_chips());
        };
        let mut session = Session::new(logic, ff);
        let mut cmd = Command::new("set_many").from(Origin::Ai);
        cmd.args = plan.values.clone();
        if let Some(f) = self.files.first() {
            cmd.args.insert("input".into(), json!(f.path));
        }
        if let Err(e) = session.apply(&cmd) {
            return self.say(&format!("That didn't fit: {e}"), vec![]);
        }
        let manifest = session.instance().manifest().clone();
        let has_timeline = manifest.views.iter().any(|v| format!("{:?}", v.layout).contains("Timeline"));
        let live: HashSet<String> = plan.values.keys().cloned().collect();
        self.active = Some(Active { tool: plan.tool.clone(), session, live, stage: has_timeline, visual: false });
        self.say(&format!("{} — change anything, then run it.", plan.summary), vec![]);
        self.refresh_composer();
        self.refresh_widget();
        self.refresh_preview();
        self.fade_live();
    }

    /// Clears the "changed from your request" highlight after a moment.
    fn fade_live(&mut self) {
        self.live_timer.start(TimerMode::SingleShot, Duration::from_secs(6), || {
            with_app(|app| {
                if let Some(a) = app.active.as_mut() {
                    a.live.clear();
                }
                app.refresh_widget();
            })
        });
    }

    fn refresh_widget(&mut self) {
        let Some(ui) = self.ui() else { return };
        let n_files = self.files.len();
        let Some(a) = self.active.as_mut() else {
            ui.set_widget_active(false);
            ui.set_stage_mode(false);
            self.left.sync(Vec::new());
            self.right.sync(Vec::new());
            return;
        };
        let duration = a.session.media().ok().flatten().and_then(|m| m.duration).unwrap_or(0.0);
        let issues = a.session.validate();
        let manifest = a.session.instance().manifest().clone();
        let state = a.session.instance().state().clone();
        let built = rows::build(&manifest, "simple", &state, &issues, &a.live, duration, a.stage);
        a.visual = built.visual;
        ui.set_w_title(manifest.name.clone().into());
        ui.set_w_summary(summarize(&a.tool, &settings_only(&state)).into());
        ui.set_range_text(built.range_text.into());
        ui.set_w_visual(built.visual);
        ui.set_run_label(if n_files > 1 { format!("Run on {n_files} files").into() } else { "Run".into() });
        if !self.busy {
            let shown: HashSet<&str> = manifest.params.iter().map(|p| p.id.as_str()).filter(|id| *id != "input").collect();
            let loose: Vec<&str> = issues
                .iter()
                .filter(|i| i.severity == Severity::Error && i.param.as_deref().is_none_or(|p| !shown.contains(p)))
                .map(|i| i.message.as_str())
                .collect();
            ui.set_status(loose.join(" ").into());
        }
        let stage = a.stage;
        self.left.sync(built.left);
        self.right.sync(built.right);
        ui.set_widget_active(true);
        ui.set_stage_mode(stage);
        let users = (0..self.messages.row_count()).filter_map(|i| self.messages.row_data(i)).filter(|m| m.kind == "user").last();
        let earlier = format!(
            "{} earlier messages{}",
            self.messages.row_count(),
            users.map(|m| format!(" · You: “{}”", m.text)).unwrap_or_default()
        );
        ui.set_earlier(earlier.into());
    }

    fn schedule_preview(&mut self) {
        self.preview_timer.start(TimerMode::SingleShot, Duration::from_millis(350), || with_app(|app| app.refresh_preview()));
    }

    pub fn refresh_preview(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some(a) = self.active.as_mut() else { return };
        let shown = a.session.media().ok().flatten().is_some_and(|m| m.main_video().is_some());
        if !shown {
            ui.set_w_has_preview(false);
            return;
        }
        match a.session.preview(None).ok().and_then(|p| Image::load_from_path(&p).ok()) {
            Some(img) => {
                ui.set_w_preview(img);
                ui.set_w_has_preview(true);
            }
            None => ui.set_w_has_preview(false),
        }
    }

    pub fn changed(&mut self, id: &str, value: Value) {
        let Some(a) = self.active.as_mut() else { return };
        match a.session.apply(&Command::set(id, value).from(Origin::Human)) {
            // Controls echo values the app just set (e.g. a slider moved by a request): not a user edit.
            Ok(changed) if changed.is_empty() => {}
            Ok(changed) => {
                a.live.remove(id);
                let preview = changed.iter().any(|c| c == "input" || c.ends_with("start") || c.ends_with("time"));
                self.refresh_widget();
                if preview {
                    self.schedule_preview();
                }
            }
            Err(e) => {
                if let Some(ui) = self.ui() {
                    ui.set_status(e.to_string().into());
                }
            }
        }
    }

    pub fn browse_param(&mut self, id: &str) {
        let save = self
            .active
            .as_ref()
            .and_then(|a| a.session.instance().manifest().param(id).cloned())
            .is_some_and(|p| matches!(p.kind, aui_core::ParamKind::OutputFile { .. }));
        let dialog = rfd::FileDialog::new();
        let picked = if save { dialog.save_file() } else { dialog.pick_file() };
        if let Some(p) = picked {
            self.changed(id, json!(p.display().to_string()));
        }
    }

    pub fn toggle_stage(&mut self) {
        if let Some(a) = self.active.as_mut() {
            a.stage = !a.stage;
        } else if let Some(ui) = self.ui() {
            ui.set_stage_mode(false);
        }
        self.left.sync(Vec::new());
        self.right.sync(Vec::new());
        self.refresh_widget();
        self.scroll_to_end();
    }

    pub fn close_widget(&mut self) {
        if self.busy {
            return;
        }
        if let Some(a) = self.active.take() {
            let name = a.session.instance().manifest().name.clone();
            self.note(&format!("Closed {name}"));
        }
        self.refresh_widget();
        self.refresh_composer();
    }

    pub fn show_plan(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some(a) = self.active.as_mut() else { return };
        let text = match a.session.plan() {
            Ok(p) => {
                let mut t = p.command_line;
                for w in p.warnings {
                    t.push_str(&format!("\nNote: {w}"));
                }
                t
            }
            Err(e) => e.to_string(),
        };
        ui.set_status(text.into());
    }

    // ------------------------------------------------------------ requests

    pub fn typing(&mut self, text: &str) {
        let Some(ui) = self.ui() else { return };
        let t = text.trim();
        let hint = if t.len() < 3 {
            String::new()
        } else {
            match parse_intent(t, self.files.first()) {
                Ok(plan) => format!("{}   ·   Enter to open, no AI needed", plan.summary),
                Err(_) => String::new(),
            }
        };
        ui.set_understood(hint.into());
    }

    pub fn submit(&mut self, text: &str) {
        let text = text.trim().to_string();
        if let Some(ui) = self.ui() {
            ui.set_composer_text(SharedString::default());
            ui.set_understood(SharedString::default());
        }
        if text.is_empty() {
            return;
        }
        self.user(&text);
        let lower = text.to_lowercase();

        if self.active.is_some() {
            match lower.as_str() {
                "run" | "run it" | "go" | "start" | "execute" | "do it" => return self.run(),
                "undo" | "redo" | "reset" => {
                    let a = self.active.as_mut().expect("checked");
                    let reply = match a.session.apply(&Command::new(&lower).from(Origin::Ai)) {
                        Ok(changed) if changed.is_empty() => "Nothing changed.".to_string(),
                        Ok(changed) => {
                            a.live = changed.iter().cloned().collect();
                            format!("Done: {}.", lower)
                        }
                        Err(e) => e.to_string(),
                    };
                    self.note(&reply);
                    self.refresh_widget();
                    self.fade_live();
                    return;
                }
                "close" | "cancel" => return if self.busy { self.cancel() } else { self.close_widget() },
                _ => {}
            }
        }

        // Short edits ("end at 1:30") change the open tool, never replace it.
        if text.split_whitespace().count() <= 5 {
            if let Some(adjust) = self.try_adjust(&text) {
                return self.update_active(adjust);
            }
        }

        match parse_intent(&text, self.files.first()) {
            Ok(plan) => {
                if self.files.is_empty() {
                    self.say(&format!("Got it: {}. Drop a file and I'll set it up.", plan.summary), vec![]);
                    self.pending = Some(plan);
                    return;
                }
                match self.fit_into_active(&plan) {
                    Some(values) => self.update_active(Plan { values, ..plan }),
                    None => self.open_plan(plan),
                }
            }
            Err(hint) => {
                if let Some(updated) = self.try_adjust(&text) {
                    return self.update_active(updated);
                }
                let chips = if self.files.is_empty() {
                    vec![]
                } else {
                    self.suggestions.iter().enumerate().map(|(i, s)| chip(format!("s:{i}"), s.title.clone(), s.icon)).collect()
                };
                self.say(&hint, chips);
            }
        }
    }

    /// Values for the open tool when the plan targets it, or one of its steps.
    fn fit_into_active(&self, plan: &Plan) -> Option<Map<String, Value>> {
        let a = self.active.as_ref()?;
        if a.tool == plan.tool {
            return Some(plan.values.clone());
        }
        let ToolRef::Composite { spec } = &a.tool else { return None };
        let fit = |id: &str, values: &Map<String, Value>| -> Option<Map<String, Value>> {
            let step = spec.steps.iter().find(|s| s.widget == id)?;
            Some(values.iter().map(|(k, v)| (format!("{}.{k}", step.prefix), v.clone())).collect())
        };
        match &plan.tool {
            ToolRef::Widget { id } => fit(id, &plan.values),
            ToolRef::Composite { spec: asked } => {
                let mut all = Map::new();
                for step in &asked.steps {
                    let pre = format!("{}.", step.prefix);
                    let sub: Map<String, Value> =
                        plan.values.iter().filter_map(|(k, v)| k.strip_prefix(&pre).map(|r| (r.to_string(), v.clone()))).collect();
                    all.extend(fit(&step.widget, &sub)?);
                }
                Some(all)
            }
        }
    }

    /// "end at 1:30" / "start 0:10" while a tool with those params is open.
    fn try_adjust(&self, text: &str) -> Option<Plan> {
        let a = self.active.as_ref()?;
        let manifest = a.session.instance().manifest();
        let lower = text.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        let time = words.iter().rev().find_map(|w| aui_core::time::parse_time(w.trim_end_matches(['s', '.'])))?;
        let key = if lower.contains("end") || lower.contains("stop") || lower.contains("until") {
            "end"
        } else if lower.contains("start") || lower.contains("begin") || lower.contains("from") {
            "start"
        } else if lower.contains("at") || lower.contains("moment") {
            "time"
        } else {
            return None;
        };
        let id = manifest.params.iter().map(|p| p.id.as_str()).find(|id| *id == key || id.ends_with(&format!(".{key}")))?;
        let mut values = Map::new();
        values.insert(id.to_string(), json!(time));
        Some(Plan { tool: a.tool.clone(), values, summary: String::new() })
    }

    fn update_active(&mut self, plan: Plan) {
        let Some(a) = self.active.as_mut() else { return };
        let mut cmd = Command::new("set_many").from(Origin::Ai);
        cmd.args = plan.values.clone();
        match a.session.apply(&cmd) {
            Ok(changed) => {
                let visible: Vec<String> = changed.into_iter().filter(|c| c != "output").collect();
                let labels: Vec<String> = visible
                    .iter()
                    .filter_map(|id| a.session.instance().manifest().param(id).map(|p| p.label.clone()))
                    .collect();
                a.live = visible.into_iter().collect();
                let reply = if labels.is_empty() { "That's already set.".to_string() } else { format!("Updated {}.", labels.join(", ")) };
                self.say(&reply, vec![]);
                self.refresh_widget();
                self.schedule_preview();
                self.fade_live();
            }
            Err(e) => self.say(&format!("I couldn't apply that: {e}"), vec![]),
        }
    }

    pub fn chip(&mut self, id: &str) {
        if id == "vm:dl" {
            #[cfg(feature = "voice")]
            self.download_voice();
        } else if id == "ff:list" {
            let chips: Vec<Chip> = self
                .releases
                .iter()
                .map(|r| chip(format!("ff:{}", r.version), format!("{} · {}", r.label(), human_size(r.size)), "upload"))
                .collect();
            self.say("Which version? The newest stable one suits almost everyone.", chips);
        } else if let Some(version) = id.strip_prefix("ff:") {
            let version = version.to_string();
            self.install_ffmpeg(&version);
        } else if let Some(i) = id.strip_prefix("s:").and_then(|i| i.parse::<usize>().ok()) {
            if let Some(s) = self.suggestions.get(i).cloned() {
                self.user(&s.title);
                self.open_plan(s.plan);
            }
        } else if let Some(rid) = id.strip_prefix("r:").and_then(|i| i.parse::<u64>().ok()) {
            if let Some(r) = self.recipes.get(rid).cloned() {
                self.user(&r.name);
                if self.files.is_empty() {
                    self.say(&format!("Drop a file and I'll run “{}” on it.", r.name), vec![]);
                    self.pending = Some(r.plan());
                } else {
                    self.open_plan(r.plan());
                }
            }
        } else if id == "reveal" {
            if let Some(l) = &self.last {
                reveal(&l.output);
            }
        } else if id == "save" {
            if let Some(l) = &self.last {
                let rid = l.recipe;
                self.recipes.pin(rid, None);
                let name = self.recipes.get(rid).map(|r| r.name.clone()).unwrap_or_default();
                self.refresh_recipes();
                self.note(&format!("Saved “{name}” as a button. It's on the start screen from now on."));
            }
        } else if id == "again" {
            if let Some(plan) = self.last.as_ref().map(|l| l.plan.clone()) {
                self.open_plan(plan);
            }
        }
    }

    // ------------------------------------------------------------ FFmpeg setup

    /// Called at start: if FFmpeg is missing, find what can be downloaded and offer it.
    pub fn check_ffmpeg(&mut self) {
        if self.ffmpeg.is_some() {
            return;
        }
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            let result = install::available();
            let _ = weak.upgrade_in_event_loop(move |_| with_app(|app| app.offer_ffmpeg(result)));
        });
    }

    fn offer_ffmpeg(&mut self, result: Result<Vec<install::Release>, FfmpegError>) {
        match result {
            Ok(releases) => {
                self.releases = releases;
                let best = self.releases.iter().find(|r| r.stable).cloned();
                let text = match best {
                    Some(r) => format!(
                        "One thing first: FFmpeg isn't installed. I can get {} for you ({}, from {}). It's a one-time step.",
                        r.label(),
                        human_size(r.size),
                        install::SOURCE
                    ),
                    None => "FFmpeg isn't installed. Pick a version to download.".into(),
                };
                self.say(&text, self.ffmpeg_chips());
            }
            Err(e) => self.say(&format!("FFmpeg isn't installed, and I couldn't download it automatically: {e}"), vec![]),
        }
    }

    fn ffmpeg_chips(&self) -> Vec<Chip> {
        let mut chips: Vec<Chip> = Vec::new();
        if let Some(r) = self.releases.iter().find(|r| r.stable) {
            chips.push(chip(format!("ff:{}", r.version), format!("Download {}", r.label()), "upload"));
        }
        if self.releases.len() > 1 {
            chips.push(chip("ff:list", "Other versions", "clock"));
        }
        chips
    }

    fn install_ffmpeg(&mut self, version: &str) {
        if self.installing.is_some() || self.ffmpeg.is_some() {
            return;
        }
        let Some(release) = self.releases.iter().find(|r| r.version == version).cloned() else { return };
        self.push(Msg { kind: "app".into(), text: format!("Downloading {}…", release.label()).into(), ..Default::default() });
        self.installing = Some(self.messages.row_count() - 1);
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            let progress_ui = weak.clone();
            let label = release.label();
            let mut last_pct = u64::MAX;
            let result = install::install(&release, &mut |done, total| {
                let pct = if total > 0 { done * 100 / total } else { 0 };
                if pct != last_pct {
                    last_pct = pct;
                    let text = format!("Downloading {label}… {pct}%  ({} of {})", human_size(done), human_size(total));
                    let _ = progress_ui.upgrade_in_event_loop(move |_| with_app(|app| app.install_progress(&text)));
                }
            });
            let label = release.label();
            let _ = weak.upgrade_in_event_loop(move |_| with_app(|app| app.ffmpeg_installed(&label, result)));
        });
    }

    fn install_progress(&mut self, text: &str) {
        if let Some(i) = self.installing {
            if let Some(mut m) = self.messages.row_data(i) {
                m.text = text.into();
                self.messages.set_row_data(i, m);
            }
        }
    }

    fn ffmpeg_installed(&mut self, label: &str, result: Result<Ffmpeg, FfmpegError>) {
        match result {
            Ok(ff) => {
                self.install_progress(&format!("{label} is ready. You won't need to do this again."));
                self.installing = None;
                self.registry = Registry::new(Some(ff.clone()));
                self.ffmpeg = Some(ff);
                let waiting: Vec<PathBuf> = self.waiting_files.drain(..).collect();
                if !waiting.is_empty() {
                    self.add_files(waiting);
                }
            }
            Err(e) => {
                self.install_progress(&format!("The download didn't finish: {e}"));
                self.installing = None;
                self.say("Want to try again?", self.ffmpeg_chips());
            }
        }
    }

    // ------------------------------------------------------------ voice

    pub fn mic(&mut self) {
        #[cfg(feature = "voice")]
        self.mic_voice();
        #[cfg(not(feature = "voice"))]
        self.note("This build has no voice dictation. Type what you want instead.");
    }

    #[cfg(feature = "voice")]
    fn mic_voice(&mut self) {
        use crate::voice;
        if let Some(mut r) = self.recorder.take() {
            r.stop();
            if let Some(ui) = self.ui() {
                ui.set_understood("Finishing…".into());
            }
            return;
        }
        if self.voice_download.is_some() {
            return;
        }
        if !voice::models_ready() {
            let text = format!(
                "Dictation runs entirely on your computer. It needs a one-time {} MB speech model from {}.",
                voice::DOWNLOAD_MB,
                voice::MODEL_SOURCE
            );
            return self.say(&text, vec![chip("vm:dl", "Download voice model", "upload")]);
        }
        if self.voice_models.is_none() {
            match voice::load_models() {
                Ok(m) => self.voice_models = Some(m),
                Err(e) => return self.say(&format!("The voice model couldn't be loaded: {e}"), vec![]),
            }
        }
        let Some(ui) = self.ui() else { return };
        let models = self.voice_models.clone().expect("loaded above");
        let prefix = ui.get_composer_text().to_string();
        ui.set_recording(true);
        ui.set_understood("Listening… press the mic again when you're done".into());
        let weak = self.ui.clone();
        self.recorder = Some(voice::start(models, move |text, done| {
            let prefix = prefix.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| match text {
                Ok(t) => {
                    let full = if prefix.trim().is_empty() { t } else { format!("{} {}", prefix.trim_end(), t) };
                    ui.set_composer_text(full.clone().into());
                    if done {
                        ui.set_recording(false);
                        with_app(|a| {
                            a.recorder = None;
                            a.typing(&full);
                        });
                    }
                }
                Err(e) => {
                    ui.set_recording(false);
                    ui.set_understood(SharedString::default());
                    with_app(|a| {
                        a.recorder = None;
                        a.note(&e);
                    });
                }
            });
        }));
    }

    #[cfg(feature = "voice")]
    fn download_voice(&mut self) {
        if self.voice_download.is_some() {
            return;
        }
        self.push(Msg { kind: "app".into(), text: "Downloading the voice model…".into(), ..Default::default() });
        self.voice_download = Some(self.messages.row_count() - 1);
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            let progress_ui = weak.clone();
            let mut last = u64::MAX;
            let result = crate::voice::download_models(&mut |done, total| {
                let mb = done >> 20;
                if mb != last {
                    last = mb;
                    let text = if total > 0 {
                        format!("Downloading the voice model… {}%", done * 100 / total)
                    } else {
                        format!("Downloading the voice model… {mb} MB")
                    };
                    let _ = progress_ui.upgrade_in_event_loop(move |_| with_app(|a| a.update_message_voice(&text)));
                }
            });
            let _ = weak.upgrade_in_event_loop(move |_| {
                with_app(|a| {
                    let text = match &result {
                        Ok(()) => "The voice model is ready. Press the mic and speak.".to_string(),
                        Err(e) => format!("The voice model didn't download: {e}"),
                    };
                    a.update_message_voice(&text);
                    a.voice_download = None;
                })
            });
        });
    }

    #[cfg(feature = "voice")]
    fn update_message_voice(&mut self, text: &str) {
        if let Some(i) = self.voice_download {
            if let Some(mut m) = self.messages.row_data(i) {
                m.text = text.into();
                self.messages.set_row_data(i, m);
            }
        }
    }

    pub fn pick_accent(&mut self, i: usize) {
        self.accent = i;
        if let Some(ui) = self.ui() {
            theme::apply(&ui, i);
        }
        if let Some(p) = prefs_path() {
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::write(p, json!({ "accent": i }).to_string());
        }
    }

    // ------------------------------------------------------------ running

    pub fn run(&mut self) {
        if self.busy {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let Some(a) = self.active.as_mut() else {
            return self.say("Open a tool first: pick a suggestion or say what you want.", vec![]);
        };
        let settings = settings_only(a.session.instance().state());
        let tool = a.tool.clone();
        // The first file uses the open tool (its output path may be customised); others get their own.
        let mut jobs: Vec<Job> = Vec::new();
        match a.session.prepare() {
            Ok(j) => jobs.push(j),
            Err(e) => {
                ui.set_status(e.to_string().into());
                return;
            }
        }
        let mut skipped = Vec::new();
        for f in self.files.iter().skip(1) {
            let logic = a.session.instance().logic().clone();
            let mut s = Session::new(logic, a.session.ffmpeg().clone());
            let mut cmd = Command::new("set_many");
            cmd.args = settings.clone();
            cmd.args.insert("input".into(), json!(f.path));
            match s.apply(&cmd).map_err(|e| e.to_string()).and_then(|_| s.prepare().map_err(|e| e.to_string())) {
                Ok(j) => jobs.push(j),
                Err(e) => skipped.push(format!("Skipping {}: {e}", file_name(&f.path))),
            }
        }
        let state = a.session.instance().state().clone();
        for s in skipped {
            self.note(&s);
        }
        let input_bytes: u64 = self.files.iter().filter_map(|m| m.size).sum();
        let summary = summarize(&tool, &settings);
        let plan = Plan { tool: tool.clone(), values: settings, summary };
        let recipe = self.recipes.record(&tool, &state);
        self.refresh_recipes();

        self.busy = true;
        self.cancel.store(false, Ordering::Relaxed);
        ui.set_busy(true);
        ui.set_progress(0.0);
        ui.set_status(jobs[0].plan.command_line.clone().into());
        let cancel = Arc::clone(&self.cancel);
        let weak = self.ui.clone();
        let total = jobs.len();
        std::thread::spawn(move || {
            let mut outputs = Vec::new();
            let mut elapsed = 0.0;
            let mut error: Option<String> = None;
            for (k, job) in jobs.iter().enumerate() {
                let w = weak.clone();
                let mut on_progress = |p: &Progress| {
                    let f = ((k as f64 + p.fraction.unwrap_or(0.0)) / total as f64) as f32;
                    let _ = w.upgrade_in_event_loop(move |ui| ui.set_progress(f));
                };
                match job.run(&cancel, &mut on_progress) {
                    Ok(r) => {
                        elapsed += r["elapsed_secs"].as_f64().unwrap_or(0.0);
                        outputs.push((job.plan.output.clone(), r["size_bytes"].as_u64().unwrap_or(0)));
                    }
                    Err(FfmpegError::Cancelled) => {
                        error = Some("Cancelled.".into());
                        break;
                    }
                    Err(e) => {
                        error = Some(match e.hint() {
                            Some(h) => format!("{e}\n{h}"),
                            None => e.to_string(),
                        });
                        break;
                    }
                }
            }
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| app.finished(outputs, elapsed, error, input_bytes, recipe, plan));
            });
        });
    }

    fn finished(&mut self, outputs: Vec<(String, u64)>, elapsed: f64, error: Option<String>, input_bytes: u64, recipe: u64, plan: Plan) {
        self.busy = false;
        let Some(ui) = self.ui() else { return };
        ui.set_busy(false);
        if let Some(err) = error {
            ui.set_status(err.clone().into());
            if outputs.is_empty() {
                return;
            }
        }
        let out_bytes: u64 = outputs.iter().map(|o| o.1).sum();
        let first = outputs[0].0.clone();
        let title = if outputs.len() == 1 { file_name(&first) } else { format!("{} files done", outputs.len()) };
        let mut sub = format!("{} → {} · {:.1}s", human_size(input_bytes), human_size(out_bytes), elapsed);
        if input_bytes > 0 && out_bytes < input_bytes {
            sub.push_str(&format!(" · {:.0}% smaller", 100.0 * (1.0 - out_bytes as f64 / input_bytes as f64)));
        }
        self.last = Some(Last { recipe, output: first, plan });
        self.active = None;
        self.refresh_widget();
        self.refresh_composer();
        ui.set_status(SharedString::default());
        let pinned = self.recipes.get(recipe).is_some_and(|r| r.pinned);
        let mut chips = vec![chip("reveal", "Show in folder", "folder")];
        if !pinned {
            chips.push(chip("save", "Save as a button", "star"));
        }
        chips.push(chip("again", "Change and run again", "refresh"));
        self.push(Msg {
            kind: "result".into(),
            text: format!("Done · {title}").into(),
            sub: sub.into(),
            chips: model(chips),
            ..Default::default()
        });
    }

    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[allow(dead_code)]
fn has_video(m: &MediaInfo) -> bool {
    m.streams.iter().any(|s| s.kind == StreamKind::Video && !s.attached_pic)
}
