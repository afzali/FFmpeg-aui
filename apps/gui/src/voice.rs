//! On-device dictation with tinyasr (optional `voice` feature, GPL-3.0-or-later).
//!
//! The microphone is captured with cpal, mixed to mono, resampled to 16 kHz and fed to a
//! tinyasr streaming session. Text appears in the composer as you speak; nothing is
//! sent anywhere. Models (English recognizer + Silero VAD) download once on first use.

use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use aui_core::i18n::{self, tr, Lang};
use aui_core::tf;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

const COMMIT: &str = "bfa610543c0dbd6aade7ef7a186986462ea380e7";
pub const MODEL_SOURCE: &str = "github.com/dkaraush/tinyasr";
/// Voice activity detection, shared by all languages: (file in the repo, local name).
const VAD: (&str, &str) = ("silero_vad.onnx.gz", "silero_vad.onnx");

/// The recognizer for a language: (file in the repo, local name, language code, download MB).
fn recognizer(lang: Lang) -> (&'static str, &'static str, &'static str, u32) {
    match lang {
        Lang::En => ("en-ru-uk.tzf.gz", "en-ru-uk.tzf", "en", 33),
        Lang::Fa => ("en-fa.tzf.gz", "en-fa.tzf", "fa", 31),
    }
}

/// Size of the first-use download for the interface language.
pub fn download_mb() -> u32 {
    recognizer(i18n::lang()).3
}

fn files(lang: Lang) -> [(&'static str, &'static str); 2] {
    let (remote, local, _, _) = recognizer(lang);
    [(remote, local), VAD]
}

fn models_dir() -> Option<PathBuf> {
    aui_ffmpeg::install::data_dir().map(|d| d.join("models"))
}

pub fn models_ready() -> bool {
    models_dir().is_some_and(|d| files(i18n::lang()).iter().all(|(_, local)| d.join(local).is_file()))
}

/// Downloads and unpacks the models. `on_progress(done, total)` in bytes (total may be 0).
pub fn download_models(on_progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    let dir = models_dir().ok_or("no folder for models")?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for (remote, local) in files(i18n::lang()) {
        if dir.join(local).is_file() {
            continue;
        }
        let url = format!("https://raw.githubusercontent.com/dkaraush/tinyasr/{COMMIT}/models/{remote}");
        let gz_path = dir.join(format!("{remote}.part"));
        aui_ffmpeg::install::download_resumable(&url, &gz_path, 0, on_progress).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let unpacked = fs::File::open(&gz_path)
            .map_err(|e| e.to_string())
            .and_then(|f| flate2::read::GzDecoder::new(f).read_to_end(&mut out).map_err(|e| e.to_string()));
        if let Err(e) = unpacked {
            let _ = fs::remove_file(&gz_path); // damaged: start over next time
            return Err(tf!("{1} is damaged ({2}). Please try again.", remote, e));
        }
        let tmp = dir.join(format!("{local}.tmp"));
        fs::File::create(&tmp).and_then(|mut f| f.write_all(&out)).map_err(|e| e.to_string())?;
        fs::rename(&tmp, dir.join(local)).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&gz_path);
    }
    Ok(())
}

pub fn load_models() -> Result<Arc<tinyasr::Models>, String> {
    let dir = models_dir().ok_or("no models folder")?;
    let [(_, asr_file), (_, vad_file)] = files(i18n::lang());
    let asr = fs::read(dir.join(asr_file)).map_err(|e| e.to_string())?;
    let vad = fs::read(dir.join(vad_file)).map_err(|e| e.to_string())?;
    let mut models = tinyasr::Models::load(tinyasr::Files { asr: &asr, vad: &vad }).map_err(str::to_string)?;
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
    models.set_threads(threads);
    Ok(Arc::new(models))
}

/// Box-filter resampler: averages the input samples that fall into each output sample.
struct Resampler {
    step: f64,
    acc: f64,
    sum: f64,
    count: u32,
}

impl Resampler {
    fn new(input_rate: u32) -> Self {
        Self { step: input_rate as f64 / tinyasr::SAMPLE_RATE as f64, acc: 0.0, sum: 0.0, count: 0 }
    }

    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &x in input {
            self.sum += x as f64;
            self.count += 1;
            self.acc += 1.0;
            if self.acc >= self.step {
                self.acc -= self.step;
                out.push((self.sum / self.count as f64) as f32);
                self.sum = 0.0;
                self.count = 0;
            }
        }
    }
}

fn join_words(words: &[tinyasr::Word], text: &mut String) {
    for w in words {
        if !text.is_empty() && !w.join && !text.ends_with(' ') {
            text.push(' ');
        }
        text.push_str(&w.text);
    }
}

pub struct Recorder {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Recorder {
    /// Stops listening; the final text arrives through the callback.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            // The worker finishes quickly; don't block the UI on it.
            std::thread::spawn(move || {
                let _ = h.join();
            });
        }
    }
}

/// Starts listening. `on_text(text, done)` is called from a worker thread with the whole
/// transcript so far; `done` is true once after `stop` (or on an error, with the message).
pub fn start(
    models: Arc<tinyasr::Models>,
    lang: Lang,
    on_text: impl Fn(Result<String, String>, bool) + Send + 'static,
) -> Recorder {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        if let Err(e) = listen(&models, lang, &flag, &on_text) {
            on_text(Err(e), true);
        }
    });
    Recorder { stop, handle: Some(handle) }
}

fn listen(models: &tinyasr::Models, lang: Lang, stop: &AtomicBool, on_text: &dyn Fn(Result<String, String>, bool)) -> Result<(), String> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or_else(|| tr("No microphone was found."))?;
    let config = device.default_input_config().map_err(|e| tf!("The microphone can't be opened: {1}", e))?;
    let rate = config.sample_rate().0;
    let channels = config.channels().max(1) as usize;
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let mono = move |data: &[f32]| -> Vec<f32> { data.chunks(channels).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect() };
    let err = |e| eprintln!("microphone: {e}");
    let stream_config: cpal::StreamConfig = config.clone().into();
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => {
            let tx = tx.clone();
            device.build_input_stream(&stream_config, move |d: &[f32], _: &_| { let _ = tx.send(mono(d)); }, err, None)
        }
        cpal::SampleFormat::I16 => {
            let tx = tx.clone();
            device.build_input_stream(
                &stream_config,
                move |d: &[i16], _: &_| {
                    let f: Vec<f32> = d.iter().map(|&s| s as f32 / 32768.0).collect();
                    let _ = tx.send(mono(&f));
                },
                err,
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let tx = tx.clone();
            device.build_input_stream(
                &stream_config,
                move |d: &[u16], _: &_| {
                    let f: Vec<f32> = d.iter().map(|&s| (s as f32 - 32768.0) / 32768.0).collect();
                    let _ = tx.send(mono(&f));
                },
                err,
                None,
            )
        }
        other => return Err(tf!("Unsupported microphone format: {1}", format!("{other:?}"))),
    }
    .map_err(|e| tf!("The microphone can't be opened: {1}", e))?;
    stream.play().map_err(|e| tf!("The microphone can't start: {1}", e))?;

    let started = Instant::now();
    let options = tinyasr::Options { clock: Some(Box::new(move || started.elapsed().as_secs_f64())), ..Default::default() };
    // The language the user speaks; a model that doesn't list it (an unexpected file) recognizes all of its own.
    let want = recognizer(lang).2;
    let known = models.langs();
    let langs: Vec<&str> = if known.iter().any(|l| l.eq_ignore_ascii_case(want)) { vec![want] } else { Vec::new() };
    let mut session = tinyasr::Session::new(models, &langs, options);
    let mut resampler = Resampler::new(rate);
    let mut committed = String::new();
    let mut partial = String::new();
    let mut pcm = Vec::new();

    let handle = |events: Vec<tinyasr::Event>, committed: &mut String, partial: &mut String| -> bool {
        let mut changed = false;
        for e in events {
            match e {
                tinyasr::Event::Commit(words) => {
                    join_words(&words, committed);
                    partial.clear();
                    changed = true;
                }
                tinyasr::Event::Partial { open, tail } => {
                    partial.clear();
                    join_words(&open, partial);
                    join_words(&tail, partial);
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    };
    let full = |c: &str, p: &str| -> String {
        match (c.is_empty(), p.is_empty()) {
            (true, _) => p.to_string(),
            (false, true) => c.to_string(),
            (false, false) => format!("{c} {p}"),
        }
    };

    while !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                pcm.clear();
                resampler.push(&chunk, &mut pcm);
                if pcm.is_empty() {
                    continue;
                }
                let events = session.push(&pcm);
                if handle(events, &mut committed, &mut partial) {
                    on_text(Ok(full(&committed, &partial)), false);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stream);
    let events = session.finish();
    handle(events, &mut committed, &mut partial);
    on_text(Ok(full(&committed, &partial)), true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Persian model downloads and loads: `cargo test -p ffmpeg-aui-gui persian_model -- --ignored`
    #[test]
    #[ignore]
    fn persian_model_loads() {
        i18n::set_lang(Lang::Fa);
        if !models_ready() {
            download_models(&mut |_, _| {}).expect("download models");
        }
        load_models().expect("load the Persian models");
        i18n::set_lang(Lang::En);
    }

    /// End-to-end recognition on a WAV file (downloads the models if needed):
    /// `AUI_TEST_WAV=speech.wav cargo test -p ffmpeg-aui-gui -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn transcribes_a_wav_file() {
        let path = std::env::var("AUI_TEST_WAV").expect("set AUI_TEST_WAV");
        if !models_ready() {
            download_models(&mut |_, _| {}).expect("download models");
        }
        let models = load_models().expect("load models");
        let bytes = fs::read(path).unwrap();
        // Minimal WAV reader: 16-bit PCM, any rate and channel count.
        let channels = u16::from_le_bytes([bytes[22], bytes[23]]) as usize;
        let rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
        let data_at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
        let samples: Vec<f32> = bytes[data_at..]
            .chunks_exact(2 * channels)
            .map(|f| i16::from_le_bytes([f[0], f[1]]) as f32 / 32768.0)
            .collect();
        let mut pcm = Vec::new();
        Resampler::new(rate).push(&samples, &mut pcm);
        pcm.extend(std::iter::repeat_n(0.0, 16_000)); // trailing silence ends the sentence
        let mut session = tinyasr::Session::new(&models, &["en"], Default::default());
        let mut text = String::new();
        let started = Instant::now();
        let mut events = Vec::new();
        for chunk in pcm.chunks(1600) {
            events.extend(session.push(chunk));
        }
        events.extend(session.finish());
        for e in events {
            if let tinyasr::Event::Commit(words) = e {
                join_words(&words, &mut text);
            }
        }
        println!("TRANSCRIPT: {text}");
        println!("audio {:.1}s, took {:.2}s", pcm.len() as f32 / 16_000.0, started.elapsed().as_secs_f32());
        assert!(text.to_lowercase().contains("compress"), "got: {text}");
    }

    #[test]
    fn resampler_averages_down_to_16k() {
        let mut r = Resampler::new(48_000);
        let mut out = Vec::new();
        r.push(&[0.0, 0.3, 0.6, 1.0, 1.0, 1.0], &mut out);
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.3).abs() < 1e-6);
        assert!((out[1] - 1.0).abs() < 1e-6);
    }
}
