//! `ffmpeg-aui` — the headless face of the widget runtime.
//!
//! Every subcommand goes through the same `Session` the GUI uses, so a widget behaves
//! identically whether a person clicks it, an AI calls it, or a script runs it.

use std::io::{BufRead, Write};

use anyhow::{bail, Context, Result};
use aui_core::runtime::{Command, Severity};
use aui_core::time::format_time;
use aui_ffmpeg::{Ffmpeg, Progress};
use aui_widgets::{Registry, Session};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};

#[derive(Parser)]
#[command(name = "ffmpeg-aui", version, about = "Executable FFmpeg widgets for people, AI and code")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List available widgets
    Widgets {
        #[arg(long)]
        json: bool,
    },
    /// Print a widget's contract (manifest) as JSON
    Describe { widget: String },
    /// Print AI tool definitions (JSON Schema) for a widget's actions
    Tools { widget: String },
    /// Show what is inside a media file
    Inspect {
        file: String,
        #[arg(long)]
        json: bool,
    },
    /// List the FFmpeg filters of the installed build (each simple one is usable as filter.<name>)
    Filters {
        /// Only filters whose name or description contains this text
        #[arg(long)]
        search: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Configure and run a widget: ffmpeg-aui run media.video.cutter -s input=a.mp4 -s start=10 -s end=1:30
    Run {
        widget: String,
        /// PARAM=VALUE, repeatable
        #[arg(short = 's', long = "set", value_name = "PARAM=VALUE")]
        set: Vec<String>,
        /// Only print the FFmpeg command
        #[arg(long)]
        plan: bool,
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Run a JSON script: {"widget": "...", "commands": [{"action": "...", "args": {...}}]}
    Script {
        /// Path to the script, or - for stdin
        file: String,
    },
    /// JSON-lines protocol on stdin/stdout for agents and other programs
    Serve { widget: String },
    /// Download FFmpeg into ffmpeg-aui's folder (newest stable unless a version is given)
    Setup {
        /// 9.1, 8.1, … or master
        version: Option<String>,
        /// Only list the versions available for this computer
        #[arg(long)]
        list: bool,
    },
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let ffmpeg = Ffmpeg::locate();
    let registry = Registry::new(ffmpeg.as_ref().ok().cloned());
    let need_ffmpeg = || ffmpeg.as_ref().map(Clone::clone).map_err(|e| anyhow::anyhow!("{e}"));

    match cli.cmd {
        Cmd::Widgets { json } => {
            let list = registry.list();
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                for w in list {
                    let inspired = w.inspired_by.map(|i| format!("  (like {i})")).unwrap_or_default();
                    println!("{:<28} {:<10} {}{}", w.id, w.kind, w.name, inspired);
                }
                println!("\nAny one-in/one-out FFmpeg filter also works as filter.<name> (see `ffmpeg-aui filters`).");
            }
        }
        Cmd::Describe { widget } => {
            let w = registry.load(&widget)?;
            println!("{}", serde_json::to_string_pretty(w.manifest())?);
        }
        Cmd::Tools { widget } => {
            let w = registry.load(&widget)?;
            println!("{}", serde_json::to_string_pretty(&w.manifest().tools())?);
        }
        Cmd::Inspect { file, json } => {
            let info = need_ffmpeg()?.probe(&file)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                print_media(&info);
            }
        }
        Cmd::Filters { search, json } => {
            let mut filters = need_ffmpeg()?.list_filters()?;
            if let Some(s) = search.map(|s| s.to_lowercase()) {
                filters.retain(|f| f.name.contains(&s) || f.description.to_lowercase().contains(&s));
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&filters)?);
            } else {
                for f in &filters {
                    let usable = if f.is_simple() { "widget" } else { "" };
                    println!("{:<22} {:<8} {:<7} {}", f.name, f.io, usable, f.description);
                }
                println!("\n{} filters", filters.len());
            }
        }
        Cmd::Run { widget, set, plan, json } => run(&registry, need_ffmpeg()?, &widget, &set, plan, json)?,
        Cmd::Script { file } => script(&registry, need_ffmpeg()?, &file)?,
        Cmd::Serve { widget } => serve(&registry, need_ffmpeg()?, &widget)?,
        Cmd::Setup { version, list } => setup(version.as_deref(), list)?,
    }
    Ok(())
}

fn setup(version: Option<&str>, list: bool) -> Result<()> {
    use aui_ffmpeg::install;
    let releases = install::available()?;
    if list {
        for r in &releases {
            println!("{:<8} {:<18} {}", r.version, r.label(), human_size(r.size));
        }
        return Ok(());
    }
    let release = match version {
        Some(v) => releases
            .iter()
            .find(|r| r.version == v)
            .with_context(|| format!("no FFmpeg {v} build for this computer; run `ffmpeg-aui setup --list`"))?,
        None => releases.iter().find(|r| r.stable).unwrap_or(&releases[0]),
    };
    eprintln!("Downloading {} ({}) from {}", release.label(), human_size(release.size), install::SOURCE);
    let ff = install::install(release, &mut |done, total| {
        let frac = if total > 0 { done as f64 / total as f64 } else { 0.0 };
        let filled = (frac * 30.0).round() as usize;
        eprint!("\r  [{}{}] {:>5.1}%  {} / {}   ", "#".repeat(filled), "-".repeat(30 - filled.min(30)), frac * 100.0, human_size(done), human_size(total));
        let _ = std::io::stderr().flush();
    })?;
    eprintln!();
    println!("Ready: {}", ff.version()?);
    println!("Installed in {}", ff.ffmpeg.parent().map(|p| p.display().to_string()).unwrap_or_default());
    Ok(())
}

fn print_media(m: &aui_core::MediaInfo) {
    println!("{}", m.path);
    println!(
        "  format   {}  duration {}  size {}  bitrate {}",
        m.format.as_deref().unwrap_or("?"),
        m.duration.map(format_time).unwrap_or_else(|| "?".into()),
        m.size.map(human_size).unwrap_or_else(|| "?".into()),
        m.bit_rate.map(|b| format!("{} kb/s", b / 1000)).unwrap_or_else(|| "?".into()),
    );
    for s in &m.streams {
        let mut parts = vec![format!("#{} {:?}", s.index, s.kind).to_lowercase(), s.codec.clone().unwrap_or_default()];
        if let (Some(w), Some(h)) = (s.width, s.height) {
            parts.push(format!("{w}x{h}"));
        }
        if let Some(f) = s.fps {
            parts.push(format!("{f:.3} fps"));
        }
        if let Some(r) = s.sample_rate {
            parts.push(format!("{r} Hz"));
        }
        if let Some(c) = &s.channel_layout {
            parts.push(c.clone());
        }
        if let Some(l) = &s.language {
            parts.push(format!("[{l}]"));
        }
        if s.attached_pic {
            parts.push("cover art".into());
        }
        println!("  {}", parts.join("  "));
    }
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

fn progress_bar(p: &Progress) {
    let frac = p.fraction.unwrap_or(0.0);
    let filled = (frac * 30.0).round() as usize;
    let speed = p.speed.map(|s| format!("{s:.1}x")).unwrap_or_default();
    eprint!(
        "\r  [{}{}] {:>5.1}%  {}  {speed}   ",
        "#".repeat(filled),
        "-".repeat(30 - filled.min(30)),
        frac * 100.0,
        format_time(p.out_time)
    );
    let _ = std::io::stderr().flush();
}

fn run(registry: &Registry, ffmpeg: Ffmpeg, widget: &str, sets: &[String], plan_only: bool, json_out: bool) -> Result<()> {
    let mut session = Session::new(registry.load(widget)?, ffmpeg);
    let mut values = serde_json::Map::new();
    for s in sets {
        let (k, v) = s.split_once('=').with_context(|| format!("`{s}` is not PARAM=VALUE"))?;
        values.insert(k.trim().to_string(), Value::String(v.to_string()));
    }
    // One command, so the whole set is validated atomically (same path as the GUI and the AI).
    let mut cmd = Command::new("set_many");
    cmd.args = values;
    session.apply(&cmd)?;

    let plan = match session.plan() {
        Ok(p) => p,
        Err(e) => {
            if json_out {
                println!("{}", serde_json::to_string_pretty(&e.to_json())?);
            } else if let aui_widgets::SessionError::Invalid(issues) = &e {
                eprintln!("Cannot run {widget}:");
                for i in issues {
                    eprintln!("  - {}{}", i.message, i.fix.as_ref().map(|f| format!("  (fix: {})", f.label)).unwrap_or_default());
                }
            }
            bail!("{e}");
        }
    };
    if !json_out {
        for i in &plan.issues {
            let tag = match i.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "note",
            };
            eprintln!("{tag}: {}", i.message);
        }
        for w in &plan.warnings {
            eprintln!("note: {w}");
        }
        eprintln!("{}", plan.command_line);
    }
    if plan_only {
        if json_out {
            println!("{}", serde_json::to_string_pretty(&plan)?);
        }
        return Ok(());
    }
    let job = session.prepare()?;
    let cancel = session.cancel_token();
    let mut on_progress = |p: &Progress| {
        if !json_out {
            progress_bar(p)
        }
    };
    match job.run(&cancel, &mut on_progress) {
        Ok(result) => {
            if json_out {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                eprintln!();
                let size = result["size_bytes"].as_u64().map(human_size).unwrap_or_default();
                println!("done: {}  {size}  in {}s", plan.output, result["elapsed_secs"]);
            }
            Ok(())
        }
        Err(e) => {
            eprintln!();
            if let Some(h) = e.hint() {
                eprintln!("hint: {h}");
            }
            bail!("{e}")
        }
    }
}

fn reply(cmd: &Command, result: Result<Value, aui_widgets::SessionError>) -> Value {
    let mut v = match result {
        Ok(r) => json!({ "ok": true, "action": cmd.action, "result": r }),
        Err(e) => {
            let mut v = e.to_json();
            v["ok"] = json!(false);
            v["action"] = json!(cmd.action);
            v
        }
    };
    if let Some(id) = &cmd.id {
        v["id"] = id.clone();
    }
    v
}

fn script(registry: &Registry, ffmpeg: Ffmpeg, file: &str) -> Result<()> {
    let text = if file == "-" {
        std::io::read_to_string(std::io::stdin())?
    } else {
        std::fs::read_to_string(file).with_context(|| format!("reading {file}"))?
    };
    let doc: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).context("script is not valid JSON")?;
    let widget = doc["widget"].as_str().context("script needs a \"widget\"")?;
    let commands: Vec<Command> = serde_json::from_value(doc["commands"].clone()).context("\"commands\" must be a list of commands")?;
    let mut session = Session::new(registry.load(widget)?, ffmpeg);
    let mut replies = Vec::new();
    for cmd in &commands {
        let r = session.handle(cmd, &mut progress_bar);
        let failed = r.is_err();
        replies.push(reply(cmd, r));
        if failed {
            break;
        }
    }
    eprintln!();
    println!("{}", serde_json::to_string_pretty(&replies)?);
    Ok(())
}

fn serve(registry: &Registry, ffmpeg: Ffmpeg, widget: &str) -> Result<()> {
    let mut session = Session::new(registry.load(widget)?, ffmpeg);
    let stdout = std::io::stdout();
    let emit = |v: &Value| {
        let mut out = stdout.lock();
        let _ = writeln!(out, "{v}");
        let _ = out.flush();
    };
    emit(&json!({ "event": "ready", "widget": session.instance().manifest().id, "tools": session.instance().manifest().tools() }));
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        // Windows shells may prefix piped input with a UTF-8 BOM.
        let line = line.trim_start_matches('\u{feff}');
        if line.trim().is_empty() {
            continue;
        }
        let cmd: Command = match serde_json::from_str(line) {
            Ok(c) => c,
            Err(e) => {
                emit(&json!({ "ok": false, "error": format!("invalid command: {e}") }));
                continue;
            }
        };
        let mut on_progress = |p: &Progress| emit(&json!({ "event": "progress", "progress": p }));
        let r = session.handle(&cmd, &mut on_progress);
        emit(&reply(&cmd, r));
    }
    Ok(())
}
