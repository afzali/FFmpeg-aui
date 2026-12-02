//! The online model's API key, kept in the system's credential store (Windows
//! Credential Manager, macOS Keychain). On Linux it is a file only the user can read.

#[cfg(any(windows, target_os = "macos"))]
fn entry() -> Option<keyring::Entry> {
    keyring::Entry::new("ffmpeg-aui", "llm-api-key").ok()
}

#[cfg(any(windows, target_os = "macos"))]
pub fn get_key() -> Option<String> {
    entry()?.get_password().ok().filter(|k| !k.is_empty())
}

#[cfg(any(windows, target_os = "macos"))]
pub fn set_key(key: Option<&str>) -> Result<(), String> {
    let e = entry().ok_or("the credential store isn't available")?;
    match key.filter(|k| !k.trim().is_empty()) {
        Some(k) => e.set_password(k.trim()).map_err(|e| e.to_string()),
        None => {
            let _ = e.delete_credential();
            Ok(())
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn path() -> Option<std::path::PathBuf> {
    aui_ffmpeg::install::data_dir().map(|d| d.join("api-key"))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn get_key() -> Option<String> {
    std::fs::read_to_string(path()?).ok().map(|s| s.trim().to_string()).filter(|k| !k.is_empty())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn set_key(key: Option<&str>) -> Result<(), String> {
    let p = path().ok_or("no data folder")?;
    match key.filter(|k| !k.trim().is_empty()) {
        Some(k) => {
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&p, k.trim()).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
            }
            Ok(())
        }
        None => {
            let _ = std::fs::remove_file(p);
            Ok(())
        }
    }
}
