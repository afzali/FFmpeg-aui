//! ffmpeg-aui desktop app.
//!
//! The window (`ui/app.slint`) is compiled ahead of time with Slint Material Components.
//! Widgets are drawn from data, so opening, adapting or editing one never rebuilds the
//! window: the app changes the rows and the user sees the controls move.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod rows;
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

    // Files passed on the command line.
    let args: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).filter(|p| p.is_file()).collect();
    if !args.is_empty() {
        slint::Timer::single_shot(std::time::Duration::from_millis(200), move || with_app(|a| a.add_files(args)));
    }

    ui.run()?;
    Ok(())
}
