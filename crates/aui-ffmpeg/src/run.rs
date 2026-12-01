//! Running FFmpeg with progress reporting and cancellation.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::{explain, Ffmpeg, FfmpegError};

#[derive(Debug, Clone, Default, Serialize)]
pub struct Progress {
    /// 0..=1 when the expected duration is known.
    pub fraction: Option<f64>,
    /// Seconds of output written so far.
    pub out_time: f64,
    /// Processing speed relative to real time.
    pub speed: Option<f64>,
    pub done: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunReport {
    pub elapsed_secs: f64,
    /// Non-fatal messages FFmpeg printed.
    pub warnings: Vec<String>,
}

const LOG_LINES: usize = 60;

impl Ffmpeg {
    /// Runs `ffmpeg` with compiled `args`. Progress is reported about twice a second.
    /// Setting `cancel` kills the process; the call then returns [`FfmpegError::Cancelled`].
    pub fn run(
        &self,
        args: &[String],
        expected_duration: Option<f64>,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&Progress),
    ) -> Result<RunReport, FfmpegError> {
        let started = Instant::now();
        let mut child = self
            .cmd(&self.ffmpeg)
            .args(["-hide_banner", "-nostdin", "-y", "-loglevel", "warning", "-progress", "pipe:1", "-nostats"])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let child = Mutex::new(child);
        let log = Mutex::new(VecDeque::new());
        let finished = AtomicBool::new(false);
        let cancelled = AtomicBool::new(false);

        let status = thread::scope(|scope| -> Result<_, FfmpegError> {
            scope.spawn(|| {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut l = log.lock().unwrap();
                    if l.len() >= LOG_LINES {
                        l.pop_front();
                    }
                    l.push_back(line);
                }
            });
            // Watchdog: cancellation must work even while FFmpeg prints nothing.
            scope.spawn(|| {
                while !finished.load(Ordering::Relaxed) {
                    if cancel.load(Ordering::Relaxed) {
                        cancelled.store(true, Ordering::Relaxed);
                        let _ = child.lock().unwrap().kill();
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            });

            let mut progress = Progress { fraction: expected_duration.map(|_| 0.0), ..Default::default() };
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Some((key, value)) = line.split_once('=') else { continue };
                let value = value.trim();
                match key.trim() {
                    "out_time_us" | "out_time_ms" => {
                        if let Ok(us) = value.parse::<i64>() {
                            progress.out_time = us.max(0) as f64 / 1e6;
                        }
                    }
                    "speed" => progress.speed = value.trim_end_matches('x').trim().parse().ok(),
                    "progress" => {
                        progress.done = value == "end";
                        progress.fraction = if progress.done {
                            Some(1.0)
                        } else {
                            expected_duration.filter(|d| *d > 0.0).map(|d| (progress.out_time / d).clamp(0.0, 1.0))
                        };
                        on_progress(&progress);
                    }
                    _ => {}
                }
            }
            let status = loop {
                match child.lock().unwrap().try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) => {}
                    Err(e) => break Err(e),
                }
                thread::sleep(Duration::from_millis(20));
            };
            // Must be set before leaving the scope, or the watchdog never stops.
            finished.store(true, Ordering::Relaxed);
            Ok(status?)
        });
        finished.store(true, Ordering::Relaxed);
        let status = status?;
        let log: Vec<String> = log.into_inner().unwrap().into_iter().collect();

        if cancelled.load(Ordering::Relaxed) {
            return Err(FfmpegError::Cancelled);
        }
        if !status.success() {
            let message = log
                .iter()
                .rev()
                .find(|l| !l.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| format!("ffmpeg exited with {status}"));
            return Err(FfmpegError::Failed { code: status.code(), hint: explain(&log), message, log });
        }
        Ok(RunReport { elapsed_secs: started.elapsed().as_secs_f64(), warnings: log })
    }
}
