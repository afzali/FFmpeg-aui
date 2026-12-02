//! Downloads FFmpeg for the user when none is installed.
//!
//! Builds come from https://github.com/BtbN/FFmpeg-Builds (Windows and Linux, x64 and
//! arm64). Every download is checked against the release's `checksums.sha256` before it
//! is unpacked, and only `ffmpeg` and `ffprobe` are kept, in ffmpeg-aui's own folder.

use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{exe, Ffmpeg, FfmpegError};

const RELEASE_API: &str = "https://api.github.com/repos/BtbN/FFmpeg-Builds/releases/tags/latest";
const USER_AGENT: &str = "ffmpeg-aui";
pub const SOURCE: &str = "github.com/BtbN/FFmpeg-Builds";

/// One downloadable FFmpeg build for this computer.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Release {
    /// `9.1`, `8.1`, … or `master` (nightly).
    pub version: String,
    pub stable: bool,
    pub asset: String,
    pub url: String,
    pub size: u64,
    pub checksums_url: Option<String>,
}

impl Release {
    pub fn label(&self) -> String {
        if self.stable {
            format!("FFmpeg {}", self.version)
        } else {
            aui_core::i18n::tr("FFmpeg nightly")
        }
    }
}

fn download_err(msg: impl Into<String>) -> FfmpegError {
    FfmpegError::Download(msg.into())
}

/// BtbN platform tag and archive extension for this computer.
fn platform() -> Option<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some(("win64", "zip")),
        ("windows", "aarch64") => Some(("winarm64", "zip")),
        ("linux", "x86_64") => Some(("linux64", "tar.xz")),
        ("linux", "aarch64") => Some(("linuxarm64", "tar.xz")),
        _ => None,
    }
}

/// ffmpeg-aui's per-user data folder.
pub fn data_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    }?;
    Some(base.join("ffmpeg-aui"))
}

fn managed_dir() -> Option<PathBuf> {
    data_dir().map(|d| d.join("ffmpeg"))
}

/// FFmpeg previously installed by ffmpeg-aui, if any.
pub fn managed() -> Option<Ffmpeg> {
    let dir = managed_dir()?;
    let current = fs::read_to_string(dir.join("current")).ok()?;
    let folder = dir.join(current.trim());
    let ff = Ffmpeg { ffmpeg: folder.join(exe("ffmpeg")), ffprobe: folder.join(exe("ffprobe")) };
    (ff.ffmpeg.is_file() && ff.ffprobe.is_file()).then_some(ff)
}

fn version_key(v: &str) -> Vec<u32> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Picks this platform's GPL builds out of the GitHub release JSON.
pub fn parse_release(json: &Value, plat: &str, ext: &str) -> Vec<Release> {
    let assets = json["assets"].as_array().cloned().unwrap_or_default();
    let checksums_url = assets
        .iter()
        .find(|a| a["name"] == "checksums.sha256")
        .and_then(|a| a["browser_download_url"].as_str())
        .map(str::to_string);
    let mut out: Vec<Release> = assets
        .iter()
        .filter_map(|a| {
            let name = a["name"].as_str()?;
            let url = a["browser_download_url"].as_str()?.to_string();
            let size = a["size"].as_u64().unwrap_or(0);
            let (version, stable) = if name == format!("ffmpeg-master-latest-{plat}-gpl.{ext}") {
                ("master".to_string(), false)
            } else {
                let rest = name.strip_prefix("ffmpeg-n")?;
                let v = rest.split('-').next()?;
                if rest != format!("{v}-latest-{plat}-gpl-{v}.{ext}") {
                    return None;
                }
                (v.to_string(), true)
            };
            Some(Release { version, stable, asset: name.to_string(), url, size, checksums_url: checksums_url.clone() })
        })
        .collect();
    out.sort_by(|a, b| b.stable.cmp(&a.stable).then_with(|| version_key(&b.version).cmp(&version_key(&a.version))));
    out
}

fn get(url: &str) -> Result<ureq::Response, FfmpegError> {
    ureq::get(url)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| download_err(format!("couldn't reach {}: {e}", url.split('/').nth(2).unwrap_or(url))))
}

/// Builds available for this computer, newest stable first, nightly last.
pub fn available() -> Result<Vec<Release>, FfmpegError> {
    let (plat, ext) = platform().ok_or_else(|| {
        download_err(if cfg!(target_os = "macos") {
            "Automatic download isn't available on macOS yet. Install FFmpeg with Homebrew: brew install ffmpeg"
        } else {
            "Automatic download isn't available for this system yet. Install FFmpeg with your package manager."
        })
    })?;
    let body = get(RELEASE_API)?.into_string().map_err(|e| download_err(e.to_string()))?;
    let json: Value = serde_json::from_str(&body).map_err(|e| FfmpegError::Parse(e.to_string()))?;
    let releases = parse_release(&json, plat, ext);
    if releases.is_empty() {
        return Err(download_err("no FFmpeg build for this system was found in the release"));
    }
    Ok(releases)
}

fn expected_checksum(release: &Release) -> Result<String, FfmpegError> {
    let url = release.checksums_url.as_deref().ok_or_else(|| download_err("the release has no checksums file"))?;
    let text = get(url)?.into_string().map_err(|e| download_err(e.to_string()))?;
    text.lines()
        .find_map(|l| {
            let mut parts = l.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?.trim_start_matches('*');
            (name == release.asset).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| download_err(format!("no checksum published for {}", release.asset)))
}

/// Downloads `url` into `dest`, resuming with HTTP Range requests when the connection
/// drops (common on unstable networks). An existing `dest` is continued, not restarted.
pub fn download_resumable(url: &str, dest: &Path, size_hint: u64, on_progress: &mut dyn FnMut(u64, u64)) -> Result<(), FfmpegError> {
    const MAX_STALLS: u32 = 30;
    let mut done = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    let mut total = size_hint;
    let mut stalls = 0;
    let mut last_error = String::new();
    loop {
        if total > 0 && done >= total {
            on_progress(done, total);
            return Ok(());
        }
        let mut request = ureq::get(url).set("User-Agent", USER_AGENT);
        if done > 0 {
            request = request.set("Range", &format!("bytes={done}-"));
        }
        let response = match request.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(416, _)) if done > 0 => {
                on_progress(done, done);
                return Ok(()); // already complete
            }
            Err(e) => {
                stalls += 1;
                last_error = e.to_string();
                if stalls > MAX_STALLS {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(500 * stalls.min(6) as u64));
                continue;
            }
        };
        let resumed = response.status() == 206;
        if done > 0 && !resumed {
            done = 0; // the server ignored the range: start over
        }
        let length: Option<u64> = response.header("Content-Length").and_then(|v| v.parse().ok());
        if let Some(full) = response.header("Content-Range").and_then(|v| v.rsplit('/').next()).and_then(|v| v.parse().ok()) {
            total = full;
        } else if let Some(len) = length {
            total = done + len;
        }
        let mut file = if done == 0 { File::create(dest)? } else { fs::OpenOptions::new().append(true).open(dest)? };
        let mut reader = response.into_reader();
        let mut buf = vec![0u8; 256 * 1024];
        let mut reported = done;
        let mut progressed = false;
        let finished = loop {
            match reader.read(&mut buf) {
                Ok(0) => break true,
                Ok(n) => {
                    file.write_all(&buf[..n])?;
                    done += n as u64;
                    progressed = true;
                    if done - reported >= 1 << 20 {
                        on_progress(done, total);
                        reported = done;
                    }
                }
                Err(e) => {
                    last_error = e.to_string();
                    break false;
                }
            }
        };
        file.flush()?;
        if finished && (total == 0 || done >= total) {
            on_progress(done, total.max(done));
            return Ok(());
        }
        stalls = if progressed { 0 } else { stalls + 1 };
        if stalls > MAX_STALLS {
            break;
        }
    }
    Err(download_err(format!("the connection kept dropping ({last_error}). Run it again to continue where it stopped.")))
}

/// Unpacks every file of a `.zip`, `.tar.gz` or `.tar.xz` archive into `target`.
pub fn extract_all(archive: &Path, target: &Path) -> Result<(), FfmpegError> {
    let name = archive.to_string_lossy().to_ascii_lowercase();
    let name = name.trim_end_matches(".part");
    if name.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(File::open(archive)?).map_err(|e| download_err(e.to_string()))?;
        zip.extract(target).map_err(|e| download_err(e.to_string()))?;
        return Ok(());
    }
    let mut tar_bytes = Vec::new();
    if name.ends_with(".tar.xz") {
        lzma_rs::xz_decompress(&mut BufReader::new(File::open(archive)?), &mut tar_bytes).map_err(|e| download_err(e.to_string()))?;
    } else {
        flate2::read::GzDecoder::new(File::open(archive)?).read_to_end(&mut tar_bytes)?;
    }
    tar::Archive::new(&tar_bytes[..]).unpack(target)?;
    Ok(())
}

pub fn sha256_file(path: &Path) -> Result<String, FfmpegError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Downloads, verifies and unpacks `release`. `on_progress(done, total)` gets bytes.
/// An interrupted download resumes on the next call.
pub fn install(release: &Release, on_progress: &mut dyn FnMut(u64, u64)) -> Result<Ffmpeg, FfmpegError> {
    let dir = managed_dir().ok_or_else(|| download_err("no folder to install into"))?;
    fs::create_dir_all(&dir)?;
    let expected = expected_checksum(release)?;

    let part = dir.join(format!("{}.part", release.asset));
    download_resumable(&release.url, &part, release.size, on_progress)?;

    let actual = sha256_file(&part)?;
    if actual != expected {
        let _ = fs::remove_file(&part);
        return Err(download_err("the download was damaged (checksum mismatch). Please try again."));
    }

    let target = dir.join(&release.version);
    fs::create_dir_all(&target)?;
    let wanted = [exe("ffmpeg"), exe("ffprobe")];
    let result = if release.asset.ends_with(".zip") {
        extract_zip(&part, &target, &wanted)
    } else {
        extract_tar_xz(&part, &target, &wanted)
    };
    let _ = fs::remove_file(&part);
    result?;
    fs::write(dir.join("current"), &release.version)?;
    managed().ok_or_else(|| download_err("FFmpeg was unpacked but can't be found"))
}

fn is_wanted(path: &str, wanted: &[String]) -> Option<String> {
    let mut parts = path.rsplit('/');
    let name = parts.next()?;
    (parts.next() == Some("bin") && wanted.iter().any(|w| w == name)).then(|| name.to_string())
}

pub fn extract_zip(archive: &Path, target: &Path, wanted: &[String]) -> Result<(), FfmpegError> {
    let mut zip = zip::ZipArchive::new(File::open(archive)?).map_err(|e| download_err(e.to_string()))?;
    let mut found = 0;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| download_err(e.to_string()))?;
        if let Some(name) = is_wanted(&entry.name().replace('\\', "/"), wanted) {
            let mut out = File::create(target.join(name))?;
            std::io::copy(&mut entry, &mut out)?;
            found += 1;
        }
    }
    if found < wanted.len() {
        return Err(download_err("the archive doesn't contain ffmpeg and ffprobe"));
    }
    Ok(())
}

fn extract_tar_xz(archive: &Path, target: &Path, wanted: &[String]) -> Result<(), FfmpegError> {
    let mut tar_bytes = Vec::new();
    lzma_rs::xz_decompress(&mut BufReader::new(File::open(archive)?), &mut tar_bytes).map_err(|e| download_err(e.to_string()))?;
    let mut tar = tar::Archive::new(&tar_bytes[..]);
    let mut found = 0;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_string_lossy().replace('\\', "/");
        if let Some(name) = is_wanted(&path, wanted) {
            entry.unpack(target.join(name))?;
            found += 1;
        }
    }
    if found < wanted.len() {
        return Err(download_err("the archive doesn't contain ffmpeg and ffprobe"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_platform_builds_in_order() {
        let release = json!({ "assets": [
            {"name": "checksums.sha256", "browser_download_url": "https://x/checksums.sha256", "size": 1},
            {"name": "ffmpeg-master-latest-win64-gpl.zip", "browser_download_url": "https://x/m.zip", "size": 10},
            {"name": "ffmpeg-n8.1-latest-win64-gpl-8.1.zip", "browser_download_url": "https://x/81.zip", "size": 8},
            {"name": "ffmpeg-n9.1-latest-win64-gpl-9.1.zip", "browser_download_url": "https://x/91.zip", "size": 9},
            {"name": "ffmpeg-n9.1-latest-win64-gpl-shared-9.1.zip", "browser_download_url": "https://x/s.zip", "size": 9},
            {"name": "ffmpeg-n9.1-latest-win64-lgpl-9.1.zip", "browser_download_url": "https://x/l.zip", "size": 9},
            {"name": "ffmpeg-n9.1-latest-linux64-gpl-9.1.tar.xz", "browser_download_url": "https://x/l.tar.xz", "size": 9}
        ]});
        let r = parse_release(&release, "win64", "zip");
        let versions: Vec<&str> = r.iter().map(|x| x.version.as_str()).collect();
        assert_eq!(versions, vec!["9.1", "8.1", "master"]);
        assert_eq!(r[0].checksums_url.as_deref(), Some("https://x/checksums.sha256"));
        assert_eq!(r[2].label(), "FFmpeg nightly");
    }

    #[test]
    fn extracts_only_ffmpeg_and_ffprobe() {
        let dir = std::env::temp_dir().join(format!("aui-zip-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("test.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&archive).unwrap());
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for name in ["ffmpeg-n9.1/bin/ffmpeg.exe", "ffmpeg-n9.1/bin/ffprobe.exe", "ffmpeg-n9.1/bin/ffplay.exe", "ffmpeg-n9.1/doc/ffmpeg.exe"] {
                w.start_file(name, opts).unwrap();
                w.write_all(name.as_bytes()).unwrap();
            }
            w.finish().unwrap();
        }
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        extract_zip(&archive, &out, &["ffmpeg.exe".into(), "ffprobe.exe".into()]).unwrap();
        assert_eq!(fs::read_to_string(out.join("ffmpeg.exe")).unwrap(), "ffmpeg-n9.1/bin/ffmpeg.exe");
        assert!(!out.join("ffplay.exe").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
