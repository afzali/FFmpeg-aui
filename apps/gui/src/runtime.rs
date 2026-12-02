//! The built-in model: llama.cpp's server plus a small GGUF model, downloaded on request
//! (checksum-verified, resumable) and run on 127.0.0.1 only. It speaks the same
//! OpenAI-compatible API as Ollama or OpenRouter, so the rest of the app doesn't care.

use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use aui_ffmpeg::install::{data_dir, download_resumable, extract_all, sha256_file};
use serde_json::Value;

pub struct BuiltinModel {
    pub id: &'static str,
    pub label: &'static str,
    pub repo: &'static str,
    pub file: &'static str,
    pub size_mb: u32,
    pub note: &'static str,
}

pub const MODELS: [BuiltinModel; 3] = [
    BuiltinModel {
        id: "qwen3.5-2b",
        label: "Qwen3.5 2B",
        repo: "unsloth/Qwen3.5-2B-GGUF",
        file: "Qwen3.5-2B-Q4_K_M.gguf",
        size_mb: 1222,
        note: "Understands the most · about 3 GB of RAM",
    },
    BuiltinModel {
        id: "qwen3.5-0.8b",
        label: "Qwen3.5 0.8B",
        repo: "unsloth/Qwen3.5-0.8B-GGUF",
        file: "Qwen3.5-0.8B-Q4_K_M.gguf",
        size_mb: 508,
        note: "Lighter · fine for everyday requests",
    },
    BuiltinModel {
        id: "functiongemma-270m",
        label: "FunctionGemma 270M",
        repo: "unsloth/functiongemma-270m-it-GGUF",
        file: "functiongemma-270m-it-Q4_K_M.gguf",
        size_mb: 241,
        note: "Experimental · smallest, but often wrong until it's trained for ffmpeg-aui",
    },
];

/// llama.cpp is about 24 MB on top of the model.
pub const SERVER_MB: u32 = 24;

pub fn model(id: &str) -> &'static BuiltinModel {
    MODELS.iter().find(|m| m.id == id).unwrap_or(&MODELS[0])
}

fn root() -> Result<PathBuf, String> {
    data_dir().map(|d| d.join("llm")).ok_or_else(|| "no data folder".to_string())
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// The CPU build of llama.cpp for this computer (works everywhere, no GPU drivers needed).
fn asset_suffix() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("-bin-win-cpu-x64.zip"),
        ("windows", "aarch64") => Some("-bin-win-cpu-arm64.zip"),
        ("linux", "x86_64") => Some("-bin-ubuntu-x64.tar.gz"),
        ("linux", "aarch64") => Some("-bin-ubuntu-arm64.tar.gz"),
        ("macos", "aarch64") => Some("-bin-macos-arm64.tar.gz"),
        ("macos", "x86_64") => Some("-bin-macos-x64.tar.gz"),
        _ => None,
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_file(&p, name) {
                return Some(found);
            }
        } else if p.file_name().and_then(|n| n.to_str()) == Some(name) {
            return Some(p);
        }
    }
    None
}

pub fn server_exe() -> Option<PathBuf> {
    let dir = root().ok()?.join("server");
    let current = fs::read_to_string(dir.join("current")).ok()?;
    find_file(&dir.join(current.trim()), exe_name())
}

pub fn model_path(id: &str) -> Option<PathBuf> {
    let p = root().ok()?.join("models").join(model(id).file);
    p.is_file().then_some(p)
}

pub fn is_ready(id: &str) -> bool {
    server_exe().is_some() && model_path(id).is_some()
}

fn get_json(url: &str) -> Result<Value, String> {
    ureq::get(url)
        .set("User-Agent", "ffmpeg-aui")
        .call()
        .map_err(|e| format!("couldn't reach {}: {e}", url.split('/').nth(2).unwrap_or(url)))?
        .into_json()
        .map_err(|e| e.to_string())
}

fn verify(path: &Path, expected: &str) -> Result<(), String> {
    let actual = sha256_file(path).map_err(|e| e.to_string())?;
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        let _ = fs::remove_file(path);
        Err("the download was damaged (checksum mismatch). Please try again.".into())
    }
}

/// Downloads what's missing. `progress(what, done, total)`.
pub fn download(id: &str, progress: &mut dyn FnMut(&str, u64, u64)) -> Result<(), String> {
    let root = root()?;
    if server_exe().is_none() {
        let suffix = asset_suffix().ok_or("the built-in model isn't available for this system")?;
        let releases = get_json("https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=10")?;
        // Daily builds upload over a few minutes: take the newest one that has our file.
        let (tag, asset) = releases
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|r| {
                let a = r["assets"].as_array()?.iter().find(|a| a["name"].as_str().is_some_and(|n| n.starts_with("llama-") && n.ends_with(suffix)))?;
                Some((r["tag_name"].as_str()?.to_string(), a.clone()))
            })
            .ok_or("no llama.cpp build for this system was found")?;
        let name = asset["name"].as_str().unwrap_or_default().to_string();
        let digest = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).ok_or("the llama.cpp build has no checksum")?.to_string();
        let dir = root.join("server");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let part = dir.join(format!("{name}.part"));
        let url = asset["browser_download_url"].as_str().unwrap_or_default();
        download_resumable(url, &part, asset["size"].as_u64().unwrap_or(0), &mut |d, t| progress("llama.cpp", d, t)).map_err(|e| e.to_string())?;
        verify(&part, &digest)?;
        let target = dir.join(&tag);
        fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        let archive = dir.join(&name);
        fs::rename(&part, &archive).map_err(|e| e.to_string())?;
        extract_all(&archive, &target).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&archive);
        fs::write(dir.join("current"), &tag).map_err(|e| e.to_string())?;
        if server_exe().is_none() {
            return Err("llama.cpp was unpacked but llama-server can't be found".into());
        }
    }
    if model_path(id).is_none() {
        let m = model(id);
        let tree = get_json(&format!("https://huggingface.co/api/models/{}/tree/main", m.repo))?;
        let entry = tree
            .as_array()
            .into_iter()
            .flatten()
            .find(|e| e["path"] == m.file)
            .ok_or_else(|| format!("{} is no longer published", m.file))?;
        let sha = entry["lfs"]["oid"].as_str().ok_or("the model has no checksum")?.to_string();
        let size = entry["lfs"]["size"].as_u64().unwrap_or(0);
        let dir = root.join("models");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let part = dir.join(format!("{}.part", m.file));
        let url = format!("https://huggingface.co/{}/resolve/main/{}", m.repo, m.file);
        download_resumable(&url, &part, size, &mut |d, t| progress(m.label, d, t)).map_err(|e| e.to_string())?;
        verify(&part, &sha)?;
        fs::rename(&part, dir.join(m.file)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A running llama.cpp server; stopped when dropped.
pub struct Server {
    child: Child,
    pub model_id: String,
    pub base_url: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aui_widgets::llm::{self, Decision, Endpoint};

    /// Downloads (if needed), starts the built-in model and sends real requests:
    /// `AUI_TEST_MODEL=functiongemma-270m cargo test -p ffmpeg-aui-gui builtin -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn builtin_model_end_to_end() {
        let id = std::env::var("AUI_TEST_MODEL").unwrap_or_else(|_| MODELS[2].id.to_string());
        let t = Instant::now();
        download(&id, &mut |_, _, _| {}).expect("download");
        println!("download/check: {:.1}s", t.elapsed().as_secs_f32());
        let t = Instant::now();
        let server = start(&id).expect("start");
        println!("server ready: {:.1}s at {}", t.elapsed().as_secs_f32(), server.base_url);
        let widgets = aui_widgets::Registry::new(None).native_manifests();
        let endpoint = Endpoint { base_url: server.base_url.clone(), api_key: None, model: id.clone() };
        let custom = std::env::var("AUI_TEST_REQUEST").ok();
        let defaults = [
            "cut from 0:15 to 1:25 and compress it to 720p",
            "extract the audio as mp3",
            "rotate it to the left",
            "this file is way too heavy to send by email",
            "I only need the bit between ten and twenty seconds",
            "turn the first three seconds into an animated loop",
        ];
        let requests: Vec<&str> = match &custom {
            Some(r) => vec![r.as_str()],
            None => defaults.to_vec(),
        };
        let mut ok = 0;
        for r in requests {
            let t = Instant::now();
            match llm::ask(&endpoint, &widgets, &[], None, r) {
                Ok(a) => {
                    ok += 1;
                    let what = match &a.decision {
                        Decision::Open(p) => format!("OPEN {} {}", p.summary, serde_json::Value::Object(p.values.clone())),
                        other => format!("{other:?}"),
                    };
                    println!("[{:.1}s] {r}\n      → {what}\n      “{}”", t.elapsed().as_secs_f32(), a.message);
                }
                Err(e) => println!("[{:.1}s] {r}\n      → ERROR {e}", t.elapsed().as_secs_f32()),
            }
        }
        assert!(ok > 0, "the model never answered");
    }
}

pub fn start(id: &str) -> Result<Server, String> {
    let exe = server_exe().ok_or("llama.cpp isn't downloaded")?;
    let model = model_path(id).ok_or("the model isn't downloaded")?;
    let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8);
    let mut cmd = Command::new(&exe);
    cmd.arg("-m").arg(&model);
    cmd.args(["--host", "127.0.0.1", "--port", &port.to_string(), "-c", "4096", "--jinja", "-t", &threads.to_string()]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let mut child = cmd.spawn().map_err(|e| format!("llama.cpp didn't start: {e}"))?;
    let base = format!("http://127.0.0.1:{port}");
    let started = Instant::now();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("llama.cpp stopped while loading the model ({status})"));
        }
        let healthy = ureq::get(&format!("{base}/health"))
            .timeout(Duration::from_secs(2))
            .call()
            .ok()
            .and_then(|r| {
                let mut s = String::new();
                r.into_reader().read_to_string(&mut s).ok()?;
                Some(s.contains("ok"))
            })
            .unwrap_or(false);
        if healthy {
            return Ok(Server { child, model_id: id.to_string(), base_url: format!("{base}/v1") });
        }
        if started.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            return Err("the model took too long to load".into());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}
