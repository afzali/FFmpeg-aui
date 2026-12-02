//! ffmpeg-aui desktop app.
//!
//! The window (`ui/app.slint`) is compiled ahead of time with Slint Material Components.
//! Widgets are drawn from data, so opening, adapting or editing one never rebuilds the
//! window: the app changes the rows and the user sees the controls move.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod rows;
mod runtime;
mod secrets;
mod theme;
#[cfg(feature = "voice")]
mod voice;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use anyhow::Result;
use aui_ffmpeg::Ffmpeg;
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::ComponentHandle;

use app::{with_app, App};

slint::include_modules!();

fn main() -> Result<()> {
    // Missing FFmpeg is fine: the app offers to download it.
    let ffmpeg = Ffmpeg::locate().ok();
    let ui = AppWindow::new()?;
    let app = Rc::new(RefCell::new(App::new(&ui, ffmpeg)));
    app::set_app(app);
    with_app(|a| a.check_ffmpeg());

    ui.on_submit(|t| with_app(|a| a.submit(&t)));
    ui.on_typing(|t| with_app(|a| a.typing(&t)));
    ui.on_mic(|| with_app(|a| a.mic()));
    ui.on_chip(|id| with_app(|a| a.chip(&id)));
    ui.on_browse_files(|| with_app(|a| a.browse_files()));
    ui.on_changed(|id, v| with_app(|a| a.changed(&id, serde_json::Value::String(v.to_string()))));
    ui.on_changed_num(|id, v| with_app(|a| a.changed(&id, serde_json::json!(((v as f64) * 100.0).round() / 100.0))));
    ui.on_browse(|id| with_app(|a| a.browse_param(&id)));
    ui.on_run(|| with_app(|a| a.run()));
    ui.on_cancel(|| with_app(|a| a.cancel()));
    ui.on_toggle_stage(|| with_app(|a| a.toggle_stage()));
    ui.on_show_plan(|| with_app(|a| a.show_plan()));
    ui.on_refresh_preview(|| with_app(|a| a.refresh_preview()));
    ui.on_close_widget(|| with_app(|a| a.close_widget()));
    ui.on_pick_accent(|i| with_app(|a| a.pick_accent(i.max(0) as usize)));
    ui.on_pick_language(|i| with_app(|a| a.pick_language(i.max(0) as usize)));
    ui.on_hint(|t| with_app(|a| a.hint(&t)));
    ui.on_pick_tool(|id| with_app(|a| a.pick_tool(&id)));
    ui.on_open_settings(|| with_app(|a| a.open_settings()));
    ui.on_settings_save(|| with_app(|a| a.settings_save()));
    ui.on_settings_test(|| with_app(|a| a.settings_test()));
    ui.on_settings_download(|i| with_app(|a| a.settings_download(i.max(0) as usize)));

    // Files dropped anywhere on the window.
    let weak = ui.as_weak();
    let dropped: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
    ui.window().on_winit_window_event(move |_, event| {
        match event {
            winit::event::WindowEvent::HoveredFile(_) => {
                if let Some(ui) = weak.upgrade() {
                    ui.set_drop_hover(true);
                }
            }
            winit::event::WindowEvent::HoveredFileCancelled => {
                if let Some(ui) = weak.upgrade() {
                    ui.set_drop_hover(false);
                }
            }
            winit::event::WindowEvent::DroppedFile(path) => {
                if let Some(ui) = weak.upgrade() {
                    ui.set_drop_hover(false);
                }
                // winit sends one event per file; collect them and handle the batch once.
                let first = dropped.borrow().is_empty();
                dropped.borrow_mut().push(path.clone());
                if first {
                    let batch = dropped.clone();
                    slint::Timer::single_shot(std::time::Duration::from_millis(60), move || {
                        let paths: Vec<PathBuf> = batch.borrow_mut().drain(..).collect();
                        with_app(|a| a.add_files(paths));
                    });
                }
            }
            _ => {}
        }
        EventResult::Propagate
    });

    // Debug aid: open a panel at start (--show settings | --show tools), for screenshots and tests.
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if let Some(panel) = raw.windows(2).find(|w| w[0] == "--show").map(|w| w[1].clone()) {
        let weak = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(1200), move || match panel.as_str() {
            "settings" => with_app(|a| a.open_settings()),
            "settings-builtin" | "settings-local" | "settings-online" => {
                with_app(|a| a.open_settings());
                if let Some(ui) = weak.upgrade() {
                    ui.set_s_mode(match panel.as_str() {
                        "settings-builtin" => 1,
                        "settings-local" => 2,
                        _ => 3,
                    });
                }
            }
            "tools" => {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_show_tools();
                }
            }
            _ => {}
        });
    }

    // Debug aids: --size 900x560 (window size), --open <tool id> (after the files load).
    let value_of = |flag: &str| raw.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone());
    if let Some((w, h)) = value_of("--size").and_then(|s| s.split_once('x').map(|(w, h)| (w.parse::<f32>(), h.parse::<f32>()))) {
        if let (Ok(w), Ok(h)) = (w, h) {
            ui.window().set_size(slint::LogicalSize::new(w, h));
        }
    }
    if let Some(tool) = value_of("--open") {
        slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || with_app(|a| a.pick_tool(&tool)));
    }

    // Files passed on the command line.
    let args: Vec<PathBuf> = raw.iter().map(PathBuf::from).filter(|p| p.is_file()).collect();
    if !args.is_empty() {
        slint::Timer::single_shot(std::time::Duration::from_millis(200), move || with_app(|a| a.add_files(args)));
    }

    ui.run()?;
    with_app(|a| a.shutdown()); // stop llama.cpp and the microphone
    Ok(())
}
