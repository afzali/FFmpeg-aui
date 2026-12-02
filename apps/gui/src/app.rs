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
use aui_core::i18n::{self, tr, tr_label, Lang};
use aui_core::tf;
use aui_core::media::MediaInfo;
use aui_core::runtime::{Command, Origin, Severity};
use aui_ffmpeg::{install, Ffmpeg, FfmpegError, Progress};
use aui_widgets::intent::{command_word, plan_steps, short_time, suggest_phrasing, tool_examples};
use aui_widgets::llm::{self, Decision, Endpoint, LlmMode};
use aui_widgets::recipes::settings_only;
use aui_widgets::{parse_intent, suggest, summarize, Job, Plan, RecipeBook, Registry, Session, Suggestion, ToolRef};
use serde_json::{json, Map, Value};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::rows;
use crate::runtime;
use crate::secrets;
use crate::theme;
use crate::{AppWindow, Chip, Ctl, L10n, ModelRow, Msg, Row, SegmentedItem, Tool};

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
    voice_models: Option<(Lang, Arc<tinyasr::Models>)>,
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
    lang: Lang,
    cancel: Arc<AtomicBool>,
    busy: bool,
    scroll: i32,
    thumbs: u32,
    llm: LlmMode,
    server: Option<runtime::Server>,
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

/// Mirrors the order of a row of items for right-to-left languages.
fn rtl_order<T>(mut v: Vec<T>) -> Vec<T> {
    if i18n::is_rtl() {
        v.reverse();
    }
    v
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
        h if h >= 1080 => tr("Full HD"),
        h if h >= 720 => tr("HD"),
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
        let q = v.height.map(quality_name).unwrap_or_else(|| tr("video"));
        tf!(
            "A {1} video{2}{3}.",
            q,
            dur.as_ref().map(|d| tf!(", {1} long", d)).unwrap_or_default(),
            size.as_ref().map(|s| tf!(", {1}", s)).unwrap_or_default()
        )
    } else if let Some(a) = m.main_audio() {
        meta.extend(a.codec.as_ref().map(|c| c.to_uppercase()));
        tf!(
            "An audio file{1}{2}.",
            dur.as_ref().map(|d| tf!(", {1} long", d)).unwrap_or_default(),
            size.as_ref().map(|s| tf!(", {1}", s)).unwrap_or_default()
        )
    } else {
        tr("A file I can read, but it has no audio or video.")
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

/// Applies values one by one, so one bad value (e.g. from an AI) doesn't sink the rest.
/// Returns (changed ids, rejected "param: reason").
fn apply_each(session: &mut Session, values: &Map<String, Value>) -> (Vec<String>, Vec<String>) {
    let mut changed = Vec::new();
    let mut rejected = Vec::new();
    for (k, v) in values {
        match session.apply(&Command::set(k, v.clone()).from(Origin::Ai)) {
            Ok(c) => changed.extend(c),
            Err(e) => rejected.push(e.to_string()),
        }
    }
    changed.sort();
    changed.dedup();
    (changed, rejected)
}

fn load_prefs() -> Value {
    prefs_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn save_pref(key: &str, value: Value) {
    let mut prefs = load_prefs();
    prefs[key] = value;
    if let Some(p) = prefs_path() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, serde_json::to_string_pretty(&prefs).unwrap_or_default());
    }
}

fn tool_icon(id: &str) -> &'static str {
    match id {
        "media.video.cutter" => "cut",
        "media.video.compressor" => "compress",
        "media.audio.extractor" => "music",
        "media.format.converter" => "convert",
        "media.image.frame" => "image",
        "media.image.gif" => "gif",
        "media.video.rotate" => "rotate",
        "media.video.speed" => "speed",
        "media.audio.loudness" => "volume",
        "media.video.mute" => "mute",
        _ => "sparkle",
    }
}

/// The saved language, else the computer's language (Persian only if it says so), else English.
fn initial_lang() -> Lang {
    if let Ok(code) = std::env::var("AUI_LANG") {
        return Lang::from_code(&code); // debug aid for screenshots
    }
    if let Some(code) = load_prefs()["lang"].as_str() {
        return Lang::from_code(code);
    }
    sys_locale::get_locale().map(|l| Lang::from_code(&l)).unwrap_or_default()
}

fn prefs_path() -> Option<PathBuf> {
    Registry::config_dir().map(|d| d.join("prefs.json"))
}

impl App {
    pub fn new(ui: &AppWindow, ffmpeg: Option<Ffmpeg>) -> Self {
        let lang = initial_lang();
        i18n::set_lang(lang);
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
            lang,
            cancel: Arc::new(AtomicBool::new(false)),
            busy: false,
            scroll: 0,
            thumbs: 0,
            llm: serde_json::from_value(load_prefs()["llm"].clone()).unwrap_or_default(),
            server: None,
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
        app.refresh_ai(ui);
        app.set_tools(ui);
        app.apply_language_ui(ui);
        app.refresh_composer();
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
        self.push(Msg { kind: "app".into(), text: text.into(), chips: model(rtl_order(a)), chips2: model(rtl_order(b)), ..Default::default() });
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
        let mut chips: Vec<Chip> = self.recipes.pinned().iter().map(|r| chip(format!("r:{}", r.id), summarize(&r.tool, &r.values), "star")).collect();
        chips.extend(self.recipes.recent(2).iter().map(|r| chip(format!("r:{}", r.id), summarize(&r.tool, &r.values), "clock")));
        chips.truncate(5);
        ui.set_recipes(model(rtl_order(chips)));
    }

    fn refresh_composer(&self) {
        let Some(ui) = self.ui() else { return };
        let attached = match self.files.as_slice() {
            [] => String::new(),
            [one] => file_name(&one.path),
            many => tf!("{1} files", many.len()),
        };
        ui.set_attached(attached.into());
        let placeholder = if self.active.is_some() {
            tr("Change anything: “end at 1:30”, “smaller”, “undo”")
        } else if self.files.is_empty() {
            tr("Drop a file, then say what you want")
        } else {
            tr("What should I do? “cut 0:15 to 1:25 and make it 720p”")
        };
        ui.set_placeholder(placeholder.into());
    }

    // ------------------------------------------------------------ files

    pub fn add_files(&mut self, paths: Vec<PathBuf>) {
        let Some(ff) = self.ffmpeg.clone() else {
            self.waiting_files.extend(paths);
            self.say(&tr("I need FFmpeg to open files. Download it first; it's one click and I'll open your files right after."), self.ffmpeg_chips());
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
                Err(e) => self.note(&tf!("I can't read {1}: {2}", file_name(&path), e)),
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
            tf!("{1} What should we do with it?", describe(&self.files[0]).1)
        } else {
            tf!("{1} files. Whatever you pick runs on each of them.", self.files.len())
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

    /// True when every value of the plan is accepted by its tool (a small model often invents values).
    fn plan_is_valid(&self, plan: &Plan) -> bool {
        let (Ok(logic), Some(ff)) = (self.registry.load_tool(&plan.tool), self.ffmpeg.clone()) else { return true };
        let mut session = Session::new(logic, ff);
        apply_each(&mut session, &plan.values).1.is_empty()
    }

    fn open_plan(&mut self, plan: Plan) {
        self.open_plan_with(plan, true);
    }

    fn open_plan_with(&mut self, plan: Plan, announce: bool) {
        let logic = match self.registry.load_tool(&plan.tool) {
            Ok(l) => l,
            Err(e) => return self.say(&tf!("I couldn't open that tool: {1}", e), vec![]),
        };
        let Some(ff) = self.ffmpeg.clone() else {
            self.pending = Some(plan);
            return self.say(&tr("I need FFmpeg for that. Download it first; it's one click."), self.ffmpeg_chips());
        };
        let mut session = Session::new(logic, ff);
        if let Some(f) = self.files.first() {
            let _ = session.apply(&Command::set("input", f.path.clone()));
        }
        let (changed, rejected) = apply_each(&mut session, &plan.values);
        let manifest = session.instance().manifest().clone();
        let has_timeline = manifest.views.iter().any(|v| format!("{:?}", v.layout).contains("Timeline"));
        let live: HashSet<String> = changed.into_iter().filter(|c| c != "output").collect();
        let summary = summarize(&plan.tool, &settings_only(session.instance().state()));
        self.active = Some(Active { tool: plan.tool.clone(), session, live, stage: has_timeline, visual: false });
        if announce {
            self.say(&tf!("{1} — change anything, then run it.", summary), vec![]);
        }
        if !rejected.is_empty() {
            self.note(&tf!("Skipped: {1}", rejected.join("; ")));
        }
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
            self.refresh_hints();
            return;
        };
        let duration = a.session.media().ok().flatten().and_then(|m| m.duration).unwrap_or(0.0);
        let issues = a.session.validate();
        let manifest = a.session.instance().manifest().clone();
        let state = a.session.instance().state().clone();
        let built = rows::build(&manifest, "simple", &state, &issues, &a.live, duration, a.stage);
        a.visual = built.visual;
        ui.set_w_title(tr_label(&manifest.name).into());
        ui.set_w_summary(summarize(&a.tool, &settings_only(&state)).into());
        ui.set_range_text(built.range_text.into());
        ui.set_w_visual(built.visual);
        ui.set_run_label(if n_files > 1 { tf!("Run on {1} files", n_files).into() } else { tr("Run").into() });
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
        let earlier = tf!(
            "{1} earlier messages{2}",
            self.messages.row_count(),
            users.map(|m| tf!(" · You: “{1}”", m.text)).unwrap_or_default()
        );
        ui.set_earlier(earlier.into());
        self.refresh_hints();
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
            self.note(&tf!("Closed {1}", tr_label(&name)));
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

    /// Live feedback while typing: what was understood, or phrases that work.
    pub fn typing(&mut self, text: &str) {
        let Some(ui) = self.ui() else { return };
        let t = text.trim();
        let tool_hints: Vec<&'static str> = self.active.as_ref().map(|a| tool_examples(&a.tool)).unwrap_or_default();
        let (understood, title, hints): (String, String, Vec<&'static str>) = if self.llm != LlmMode::Off {
            if t.is_empty() {
                (String::new(), tr("Try:"), tool_hints)
            } else {
                (tf!("Enter to ask {1}", self.ai_label()), String::new(), Vec::new())
            }
        } else if t.len() < 3 {
            (String::new(), tr("Try:"), tool_hints)
        } else if t.split_whitespace().count() <= 5 && self.try_adjust(t).is_some() {
            (tr("Enter to apply to the open tool"), String::new(), Vec::new())
        } else {
            match parse_intent(t, self.files.first()) {
                Ok(plan) => (tf!("{1}   ·   Enter to open", plan.summary), String::new(), Vec::new()),
                Err(_) => {
                    let hints = if tool_hints.is_empty() { suggest_phrasing(t) } else { tool_hints };
                    (String::new(), tr("Not sure yet. Try:"), hints)
                }
            }
        };
        ui.set_understood(understood.into());
        ui.set_hints_title(title.into());
        ui.set_hints(model(rtl_order(hints.iter().map(|h| chip(format!("h:{h}"), *h, "sparkle")).collect())));
    }

    fn refresh_hints(&mut self) {
        let text = self.ui().map(|ui| ui.get_composer_text().to_string()).unwrap_or_default();
        self.typing(&text);
    }

    /// A hint chip: put the phrase in the composer so the user can adjust it.
    pub fn hint(&mut self, text: &str) {
        if let Some(ui) = self.ui() {
            ui.set_composer_text(text.into());
        }
        self.typing(text);
    }

    pub fn submit(&mut self, text: &str) {
        let text = text.trim().to_string();
        if let Some(ui) = self.ui() {
            ui.set_composer_text(SharedString::default());
            ui.set_understood(SharedString::default());
            ui.set_hints(model(Vec::new()));
        }
        if text.is_empty() {
            return;
        }
        self.user(&text);
        if self.active.is_some() {
            match command_word(&text) {
                Some("run") => return self.run(),
                Some(verb @ ("undo" | "redo" | "reset")) => {
                    let a = self.active.as_mut().expect("checked");
                    let reply = match a.session.apply(&Command::new(verb).from(Origin::Ai)) {
                        Ok(changed) if changed.is_empty() => tr("Nothing changed."),
                        Ok(changed) => {
                            a.live = changed.iter().cloned().collect();
                            match verb {
                                "undo" => tr("Done: undo."),
                                "redo" => tr("Done: redo."),
                                _ => tr("Done: reset."),
                            }
                        }
                        Err(e) => e.to_string(),
                    };
                    self.note(&reply);
                    self.refresh_widget();
                    self.fade_live();
                    return;
                }
                Some("close" | "cancel") => return if self.busy { self.cancel() } else { self.close_widget() },
                _ => {}
            }
        }

        if self.llm != LlmMode::Off {
            return self.ask_llm(text);
        }
        self.rules_request(&text);
    }

    /// Understanding with the built-in patterns (AI off, or as a fallback).
    fn rules_request(&mut self, text: &str) {
        // Short edits ("end at 1:30") change the open tool, never replace it.
        if text.split_whitespace().count() <= 5 {
            if let Some(adjust) = self.try_adjust(text) {
                return self.update_active(adjust);
            }
        }
        match parse_intent(text, self.files.first()) {
            Ok(plan) => self.apply_plan(plan, true),
            Err(_) => {
                let tool_hints: Vec<&'static str> = self.active.as_ref().map(|a| tool_examples(&a.tool)).unwrap_or_default();
                let phrases = if tool_hints.is_empty() { suggest_phrasing(text) } else { tool_hints };
                let chips = phrases.iter().map(|p| chip(format!("h:{p}"), *p, "sparkle")).collect();
                self.say(&tr("I didn't catch that. Try one of these phrases, or pick a tool from the + menu."), chips);
            }
        }
    }

    /// Opens a plan, or merges it into the open tool when it fits there.
    fn apply_plan(&mut self, plan: Plan, announce: bool) {
        if self.files.is_empty() {
            self.say(&tf!("Got it: {1}. Drop a file and I'll set it up.", plan.summary), vec![]);
            self.pending = Some(plan);
            return;
        }
        match self.fit_into_active(&plan) {
            Some(values) => self.update_active_with(Plan { values, ..plan }, announce),
            None => self.open_plan_with(plan, announce),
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
        let times: Vec<f64> = words.iter().filter_map(|w| aui_core::time::parse_time(w.trim_end_matches(['s', '.']))).collect();
        // Two times are a range ("from 0:05 to 0:20"): that's for the full parser.
        if times.len() != 1 {
            return None;
        }
        let time = times[0];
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
        self.update_active_with(plan, true);
    }

    fn update_active_with(&mut self, plan: Plan, announce: bool) {
        let Some(a) = self.active.as_mut() else { return };
        let (changed, rejected) = apply_each(&mut a.session, &plan.values);
        if !rejected.is_empty() {
            let msg = tf!("Skipped: {1}", rejected.join("; "));
            self.note(&msg);
        }
        let Some(a) = self.active.as_mut() else { return };
        let visible: Vec<String> = changed.into_iter().filter(|c| c != "output").collect();
        let labels: Vec<String> = visible
            .iter()
            .filter_map(|id| a.session.instance().manifest().param(id).map(|p| tr_label(&p.label)))
            .collect();
        a.live = visible.into_iter().collect();
        if labels.is_empty() {
            if rejected.is_empty() {
                self.say(&tr("That's already set."), vec![]);
            }
        } else if announce {
            self.say(&tf!("Updated {1}.", labels.join(", ")), vec![]);
        }
        self.refresh_widget();
        self.schedule_preview();
        self.fade_live();
    }

    pub fn chip(&mut self, id: &str) {
        if let Some(phrase) = id.strip_prefix("h:") {
            let phrase = phrase.to_string();
            self.hint(&phrase);
        } else if id == "vm:dl" {
            #[cfg(feature = "voice")]
            self.download_voice();
        } else if id == "ff:list" {
            let chips: Vec<Chip> = self
                .releases
                .iter()
                .map(|r| chip(format!("ff:{}", r.version), format!("{} · {}", r.label(), human_size(r.size)), "upload"))
                .collect();
            self.say(&tr("Which version? The newest stable one suits almost everyone."), chips);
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
                self.user(&summarize(&r.tool, &r.values));
                if self.files.is_empty() {
                    self.say(&tf!("Drop a file and I'll run “{1}” on it.", summarize(&r.tool, &r.values)), vec![]);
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
                let name = self.recipes.get(rid).map(|r| summarize(&r.tool, &r.values)).unwrap_or_default();
                self.refresh_recipes();
                self.note(&tf!("Saved “{1}” as a button. It's on the start screen from now on.", name));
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
                    Some(r) => tf!(
                        "One thing first: FFmpeg isn't installed. I can get {1} for you ({2}, from {3}). It's a one-time step.",
                        r.label(),
                        human_size(r.size),
                        install::SOURCE
                    ),
                    None => tr("FFmpeg isn't installed. Pick a version to download."),
                };
                self.say(&text, self.ffmpeg_chips());
            }
            Err(e) => self.say(&tf!("FFmpeg isn't installed, and I couldn't download it automatically: {1}", e), vec![]),
        }
    }

    fn ffmpeg_chips(&self) -> Vec<Chip> {
        let mut chips: Vec<Chip> = Vec::new();
        if let Some(r) = self.releases.iter().find(|r| r.stable) {
            chips.push(chip(format!("ff:{}", r.version), tf!("Download {1}", r.label()), "upload"));
        }
        if self.releases.len() > 1 {
            chips.push(chip("ff:list", tr("Other versions"), "clock"));
        }
        chips
    }

    fn install_ffmpeg(&mut self, version: &str) {
        if self.installing.is_some() || self.ffmpeg.is_some() {
            return;
        }
        let Some(release) = self.releases.iter().find(|r| r.version == version).cloned() else { return };
        self.push(Msg { kind: "app".into(), text: tf!("Downloading {1}…", release.label()).into(), ..Default::default() });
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
                    let text = tf!("Downloading {1}… {2}%  ({3} of {4})", label, pct, human_size(done), human_size(total));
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
                self.install_progress(&tf!("{1} is ready. You won't need to do this again.", label));
                self.installing = None;
                self.registry = Registry::new(Some(ff.clone()));
                self.ffmpeg = Some(ff);
                let waiting: Vec<PathBuf> = self.waiting_files.drain(..).collect();
                if !waiting.is_empty() {
                    self.add_files(waiting);
                }
            }
            Err(e) => {
                self.install_progress(&tf!("The download didn't finish: {1}", e));
                self.installing = None;
                self.say(&tr("Want to try again?"), self.ffmpeg_chips());
            }
        }
    }

    // ------------------------------------------------------------ AI

    fn ai_label(&self) -> String {
        match &self.llm {
            LlmMode::Builtin { model } => tf!("{1} · on this computer", runtime::model(model).label),
            other => other.label(),
        }
    }

    fn refresh_ai(&self, ui: &AppWindow) {
        ui.set_ai_label(self.ai_label().into());
        ui.set_ai_on(self.llm != LlmMode::Off);
    }

    fn set_tools(&self, ui: &AppWindow) {
        let tools: Vec<Tool> = self
            .registry
            .native_manifests()
            .iter()
            .map(|m| {
                // First sentence ("H.264" must not end it).
                let sub = tr(&m.description).split(". ").next().unwrap_or_default().trim().trim_end_matches('.').to_string();
                Tool { id: m.id.clone().into(), label: tr_label(&m.name).into(), sub: sub.into(), icon: tool_icon(&m.id).into() }
            })
            .collect();
        let half = tools.len().div_ceil(2);
        ui.set_tools_a(model(tools[..half].to_vec()));
        ui.set_tools_b(model(tools[half..].to_vec()));
    }

    /// The + menu: open a tool directly (asks for a file first if there is none).
    pub fn pick_tool(&mut self, id: &str) {
        let plan = plan_steps(vec![("main", id, Map::new())]);
        if self.files.is_empty() {
            let name = self.registry.native_manifests().into_iter().find(|m| m.id == id).map(|m| m.name).unwrap_or_default();
            self.pending = Some(plan);
            self.say(&tf!("Choose a file for {1}, or drop one on the window.", tr_label(&name)), vec![]);
            self.browse_files();
        } else {
            self.open_plan(plan);
        }
    }

    fn ask_llm(&mut self, text: String) {
        let widgets = self.registry.native_manifests();
        let files = self.files.clone();
        let open = self.active.as_ref().map(|a| (a.session.instance().manifest().clone(), a.session.instance().state().clone()));
        let mode = self.llm.clone();
        let running = self.server.as_ref().map(|s| (s.model_id.clone(), s.base_url.clone()));
        let label = self.ai_label();
        self.push(Msg { kind: "app".into(), text: tf!("Thinking… ({1})", label).into(), ..Default::default() });
        let index = self.messages.row_count() - 1;
        std::thread::spawn(move || {
            let mut started = None;
            let endpoint = match &mode {
                LlmMode::Builtin { model } => match running.filter(|(id, _)| id == model) {
                    Some((_, url)) => Ok(Endpoint { base_url: url, api_key: None, model: model.clone() }),
                    None => runtime::start(model).map(|server| {
                        let e = Endpoint { base_url: server.base_url.clone(), api_key: None, model: model.clone() };
                        started = Some(server);
                        e
                    }),
                },
                LlmMode::Local { base_url, model } => Ok(Endpoint { base_url: base_url.clone(), api_key: None, model: model.clone() }),
                LlmMode::Online { base_url, model } => {
                    Ok(Endpoint { base_url: base_url.clone(), api_key: secrets::get_key(), model: model.clone() })
                }
                LlmMode::Off => Err("AI is off".to_string()),
            };
            let result = endpoint.and_then(|e| llm::ask(&e, &widgets, &files, open.as_ref().map(|(m, s)| (m, s)), &text));
            let _ = slint::invoke_from_event_loop(move || with_app(|a| a.llm_done(index, text, result, started)));
        });
    }

    fn llm_done(&mut self, index: usize, text: String, result: Result<llm::Answer, String>, started: Option<runtime::Server>) {
        if started.is_some() {
            self.server = started;
        }
        let set_text = |a: &mut App, t: &str| {
            if let Some(mut m) = a.messages.row_data(index) {
                m.text = t.into();
                a.messages.set_row_data(index, m);
            }
        };
        match result {
            // A model that neither calls a tool nor says anything has not understood: use the patterns.
            Ok(answer) if answer.message.trim().is_empty() && matches!(answer.decision, Decision::Chat) => {
                set_text(self, &tr("The AI didn't understand that. I used the built-in patterns instead."));
                self.rules_request(&text);
            }
            Ok(answer) if matches!(&answer.decision, Decision::Open(p) if !self.plan_is_valid(p)) => {
                set_text(self, &tr("The AI's answer didn't fit the tool. I used the built-in patterns instead."));
                self.rules_request(&text);
            }
            Ok(answer) => {
                let message = if answer.message.is_empty() { tr("Here you go.") } else { answer.message.clone() };
                set_text(self, &message);
                match answer.decision {
                    Decision::Open(plan) => self.apply_plan(plan, false),
                    Decision::Update(values) => match self.active.as_ref().map(|a| a.tool.clone()) {
                        Some(tool) => self.update_active_with(Plan { tool, values, summary: String::new() }, false),
                        None => self.note(&tr("There's no open tool to change.")),
                    },
                    Decision::Run => self.run(),
                    Decision::Chat => {}
                }
            }
            Err(e) => {
                set_text(self, &tf!("The AI didn't answer ({1}). I used the built-in patterns instead.", e));
                self.rules_request(&text);
            }
        }
    }

    pub fn open_settings(&mut self) {
        let Some(ui) = self.ui() else { return };
        let saved = load_prefs()["llm_saved"].clone();
        let s = |k: &str, d: &str| saved[k].as_str().filter(|v| !v.is_empty()).unwrap_or(d).to_string();
        let mut local_url = s("local_url", "http://localhost:11434/v1");
        let mut local_model = s("local_model", "");
        let mut online_url = s("online_url", "https://openrouter.ai/api/v1");
        let mut online_model = s("online_model", "");
        let mut builtin = saved["builtin"].as_str().unwrap_or(runtime::MODELS[0].id).to_string();
        let mode = match &self.llm {
            LlmMode::Off => 0,
            LlmMode::Builtin { model } => {
                builtin = model.clone();
                1
            }
            LlmMode::Local { base_url, model } => {
                (local_url, local_model) = (base_url.clone(), model.clone());
                2
            }
            LlmMode::Online { base_url, model } => {
                (online_url, online_model) = (base_url.clone(), model.clone());
                3
            }
        };
        let items: Vec<SegmentedItem> = rtl_order(
            [tr("Off"), tr("Built-in"), tr("Local"), tr("Online")]
                .iter()
                .map(|t| SegmentedItem { icon: Image::default(), text: t.as_str().into() })
                .collect(),
        );
        ui.set_s_mode_items(model(items));
        ui.set_s_mode(mode);
        ui.set_s_builtin(runtime::MODELS.iter().position(|m| m.id == builtin).unwrap_or(0) as i32);
        ui.set_s_local_url(local_url.into());
        ui.set_s_local_model(local_model.into());
        ui.set_s_online_url(online_url.into());
        ui.set_s_online_model(online_model.into());
        ui.set_s_online_key(SharedString::default());
        ui.set_s_key_hint(
            if secrets::get_key().is_some() { tr("A key is saved. Leave this empty to keep it.") } else { tr("Kept in your system's credential store") }.into(),
        );
        ui.set_s_status(SharedString::default());
        ui.set_s_busy(false);
        Self::refresh_model_rows(&ui);
        ui.set_settings_open(true);
    }

    fn refresh_model_rows(ui: &AppWindow) {
        let server_missing = runtime::server_exe().is_none();
        let rows: Vec<ModelRow> = runtime::MODELS
            .iter()
            .map(|m| {
                let mb = m.size_mb + if server_missing { runtime::SERVER_MB } else { 0 };
                let size = if mb >= 1000 { format!("{:.1} GB", mb as f64 / 1000.0) } else { format!("{mb} MB") };
                ModelRow { label: m.label.into(), note: tr(m.note).into(), status: tf!("Download {1}", size).into(), ready: runtime::is_ready(m.id) }
            })
            .collect();
        ui.set_s_models(model(rows));
    }

    fn mode_from_ui(ui: &AppWindow) -> LlmMode {
        let idx = (ui.get_s_builtin().max(0) as usize).min(runtime::MODELS.len() - 1);
        match ui.get_s_mode() {
            1 => LlmMode::Builtin { model: runtime::MODELS[idx].id.to_string() },
            2 => LlmMode::Local { base_url: ui.get_s_local_url().trim().to_string(), model: ui.get_s_local_model().trim().to_string() },
            3 => LlmMode::Online { base_url: ui.get_s_online_url().trim().to_string(), model: ui.get_s_online_model().trim().to_string() },
            _ => LlmMode::Off,
        }
    }

    fn check_mode(ui: &AppWindow, mode: &LlmMode) -> Result<(), String> {
        match mode {
            LlmMode::Builtin { model } if !runtime::is_ready(model) => Err(tf!("Download {1} first.", runtime::model(model).label)),
            LlmMode::Local { base_url, model } | LlmMode::Online { base_url, model } if base_url.is_empty() || model.is_empty() => {
                Err(tr("Fill in the address and the model."))
            }
            LlmMode::Online { .. } if ui.get_s_online_key().trim().is_empty() && secrets::get_key().is_none() => Err(tr("Add your API key.")),
            _ => Ok(()),
        }
    }

    pub fn settings_save(&mut self) {
        let Some(ui) = self.ui() else { return };
        let mode = Self::mode_from_ui(&ui);
        if let Err(e) = Self::check_mode(&ui, &mode) {
            return ui.set_s_status(e.into());
        }
        let key = ui.get_s_online_key().to_string();
        if matches!(mode, LlmMode::Online { .. }) && !key.trim().is_empty() {
            if let Err(e) = secrets::set_key(Some(&key)) {
                return ui.set_s_status(tf!("The key couldn't be saved: {1}", e).into());
            }
        }
        if self.server.as_ref().is_some_and(|s| mode != (LlmMode::Builtin { model: s.model_id.clone() })) {
            self.server = None; // stops llama.cpp
        }
        save_pref(
            "llm_saved",
            json!({
                "local_url": ui.get_s_local_url().to_string(),
                "local_model": ui.get_s_local_model().to_string(),
                "online_url": ui.get_s_online_url().to_string(),
                "online_model": ui.get_s_online_model().to_string(),
                "builtin": runtime::MODELS[(ui.get_s_builtin().max(0) as usize).min(runtime::MODELS.len() - 1)].id,
            }),
        );
        save_pref("llm", serde_json::to_value(&mode).unwrap_or_default());
        self.llm = mode;
        self.refresh_ai(&ui);
        ui.set_settings_open(false);
        let note = match self.llm {
            LlmMode::Off => tr("Requests are understood with built-in patterns now."),
            _ => tf!("Requests now go to {1}.", self.ai_label()),
        };
        self.note(&note);
        self.refresh_hints();
    }

    pub fn settings_test(&mut self) {
        let Some(ui) = self.ui() else { return };
        let mode = Self::mode_from_ui(&ui);
        if let Err(e) = Self::check_mode(&ui, &mode) {
            return ui.set_s_status(e.into());
        }
        let typed_key = ui.get_s_online_key().trim().to_string();
        ui.set_s_busy(true);
        ui.set_s_status(tr("Testing…").into());
        std::thread::spawn(move || {
            let mut server = None;
            let endpoint = match &mode {
                LlmMode::Builtin { model } => runtime::start(model).map(|s| {
                    let e = Endpoint { base_url: s.base_url.clone(), api_key: None, model: model.clone() };
                    server = Some(s);
                    e
                }),
                LlmMode::Local { base_url, model } => Ok(Endpoint { base_url: base_url.clone(), api_key: None, model: model.clone() }),
                LlmMode::Online { base_url, model } => Ok(Endpoint {
                    base_url: base_url.clone(),
                    api_key: if typed_key.is_empty() { secrets::get_key() } else { Some(typed_key) },
                    model: model.clone(),
                }),
                LlmMode::Off => Err("nothing to test".into()),
            };
            let status = match endpoint.and_then(|e| llm::test(&e)) {
                Ok(reply) => tf!("It works. The model answered: “{1}”", reply),
                Err(e) => tf!("It didn't work: {1}", e),
            };
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|a| {
                    if let Some(s) = server {
                        a.server = Some(s); // keep it running: the first request will be fast
                    }
                    if let Some(ui) = a.ui() {
                        ui.set_s_status(status.into());
                        ui.set_s_busy(false);
                    }
                })
            });
        });
    }

    pub fn settings_download(&mut self, index: usize) {
        let Some(ui) = self.ui() else { return };
        let Some(m) = runtime::MODELS.get(index) else { return };
        ui.set_s_busy(true);
        ui.set_s_status(tf!("Getting ready to download {1}…", m.label).into());
        let id = m.id;
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            let progress_ui = weak.clone();
            let mut last = u64::MAX;
            let result = runtime::download(id, &mut |what, done, total| {
                let pct = if total > 0 { done * 100 / total } else { 0 };
                if pct != last {
                    last = pct;
                    let text = tf!("Downloading {1}… {2}%  ({3} of {4})", what, pct, human_size(done), human_size(total));
                    let _ = progress_ui.upgrade_in_event_loop(move |ui| ui.set_s_status(text.into()));
                }
            });
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_s_busy(false);
                ui.set_s_status(match result {
                    Ok(()) => tr("Ready. Press Save to use it.").into(),
                    Err(e) => tf!("The download didn't finish: {1}. Press Download again to continue.", e).into(),
                });
                App::refresh_model_rows(&ui);
            });
        });
    }

    /// Called when the window closes: stop llama.cpp and the microphone.
    pub fn shutdown(&mut self) {
        self.server = None;
        #[cfg(feature = "voice")]
        if let Some(mut r) = self.recorder.take() {
            r.stop();
        }
    }

    // ------------------------------------------------------------ voice

    pub fn mic(&mut self) {
        #[cfg(feature = "voice")]
        self.mic_voice();
        #[cfg(not(feature = "voice"))]
        self.note(&tr("This build has no voice dictation. Type what you want instead."));
    }

    #[cfg(feature = "voice")]
    fn mic_voice(&mut self) {
        use crate::voice;
        if let Some(mut r) = self.recorder.take() {
            r.stop();
            if let Some(ui) = self.ui() {
                ui.set_understood(tr("Finishing…").into());
            }
            return;
        }
        if self.voice_download.is_some() {
            return;
        }
        if !voice::models_ready() {
            let text = tf!(
                "Dictation runs entirely on your computer. It needs a one-time {1} MB speech model from {2}.",
                voice::download_mb(),
                voice::MODEL_SOURCE
            );
            return self.say(&text, vec![chip("vm:dl", tr("Download voice model"), "upload")]);
        }
        if self.voice_models.as_ref().is_none_or(|(l, _)| *l != i18n::lang()) {
            match voice::load_models() {
                Ok(m) => self.voice_models = Some((i18n::lang(), m)),
                Err(e) => return self.say(&tf!("The voice model couldn't be loaded: {1}", e), vec![]),
            }
        }
        let Some(ui) = self.ui() else { return };
        let models = self.voice_models.as_ref().map(|(_, m)| m.clone()).expect("loaded above");
        let lang = i18n::lang();
        let prefix = ui.get_composer_text().to_string();
        ui.set_recording(true);
        ui.set_understood(tr("Listening… press the mic again when you're done").into());
        let weak = self.ui.clone();
        self.recorder = Some(voice::start(models, lang, move |text, done| {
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
        self.push(Msg { kind: "app".into(), text: tr("Downloading the voice model…").into(), ..Default::default() });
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
                        tf!("Downloading the voice model… {1}%", done * 100 / total)
                    } else {
                        tf!("Downloading the voice model… {1} MB", mb)
                    };
                    let _ = progress_ui.upgrade_in_event_loop(move |_| with_app(|a| a.update_message_voice(&text)));
                }
            });
            let _ = weak.upgrade_in_event_loop(move |_| {
                with_app(|a| {
                    let text = match &result {
                        Ok(()) => tr("The voice model is ready. Press the mic and speak."),
                        Err(e) => tf!("The voice model didn't download: {1}", e),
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
        save_pref("accent", json!(i));
    }

    // ------------------------------------------------------------ language

    /// Direction, translations and the language picker of the window.
    fn apply_language_ui(&self, ui: &AppWindow) {
        ui.global::<L10n>().set_rtl(i18n::is_rtl());
        let _ = slint::select_bundled_translation(i18n::lang().code());
        let items: Vec<SegmentedItem> = [Lang::En, Lang::Fa]
            .iter()
            .map(|l| SegmentedItem { icon: Image::default(), text: l.native_name().into() })
            .collect();
        ui.set_lang_items(model(items));
        ui.set_lang_index(if self.lang == Lang::Fa { 1 } else { 0 });
    }

    /// Chip rows are laid out left to right, so a direction change reverses them.
    fn mirror_chips(&self) {
        let reversed = |c: ModelRc<Chip>| {
            let mut v: Vec<Chip> = c.iter().collect();
            v.reverse();
            model(v)
        };
        for i in 0..self.messages.row_count() {
            if let Some(mut m) = self.messages.row_data(i) {
                if m.chips.row_count() + m.chips2.row_count() == 0 {
                    continue;
                }
                m.chips = reversed(m.chips.clone());
                m.chips2 = reversed(m.chips2.clone());
                self.messages.set_row_data(i, m);
            }
        }
    }

    /// Switches the interface language. Earlier messages keep the language they were written in.
    pub fn pick_language(&mut self, i: usize) {
        let lang = if i == 1 { Lang::Fa } else { Lang::En };
        if lang == self.lang {
            return;
        }
        let direction_changed = i18n::is_rtl() != lang.is_rtl();
        self.lang = lang;
        i18n::set_lang(lang);
        save_pref("lang", json!(lang.code()));
        let Some(ui) = self.ui() else { return };
        self.apply_language_ui(&ui);
        self.refresh_ai(&ui);
        self.set_tools(&ui);
        self.refresh_recipes();
        self.refresh_composer();
        if direction_changed {
            self.mirror_chips();
        }
        // Rebuild the open tool's controls so every label and option is in the new language.
        self.left.sync(Vec::new());
        self.right.sync(Vec::new());
        self.refresh_widget();
        self.refresh_hints();
    }

    // ------------------------------------------------------------ running

    pub fn run(&mut self) {
        if self.busy {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let Some(a) = self.active.as_mut() else {
            return self.say(&tr("Open a tool first: pick a suggestion or say what you want."), vec![]);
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
                Err(e) => skipped.push(tf!("Skipping {1}: {2}", file_name(&f.path), e)),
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
                        error = Some(tr("Cancelled."));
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
        let title = if outputs.len() == 1 { file_name(&first) } else { tf!("{1} files done", outputs.len()) };
        let mut sub = tf!("{1} → {2} · {3}s", human_size(input_bytes), human_size(out_bytes), format!("{elapsed:.1}"));
        if input_bytes > 0 && out_bytes < input_bytes {
            sub.push_str(&tf!(" · {1}% smaller", format!("{:.0}", 100.0 * (1.0 - out_bytes as f64 / input_bytes as f64))));
        }
        self.last = Some(Last { recipe, output: first, plan });
        self.active = None;
        self.refresh_widget();
        self.refresh_composer();
        ui.set_status(SharedString::default());
        let pinned = self.recipes.get(recipe).is_some_and(|r| r.pinned);
        let mut chips = vec![chip("reveal", tr("Show in folder"), "folder")];
        if !pinned {
            chips.push(chip("save", tr("Save as a button"), "star"));
        }
        chips.push(chip("again", tr("Change and run again"), "refresh"));
        self.push(Msg {
            kind: "result".into(),
            text: tf!("Done · {1}", title).into(),
            sub: sub.into(),
            chips: model(rtl_order(chips)),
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
