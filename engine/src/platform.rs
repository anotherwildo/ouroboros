//! The few things that differ between Linux, macOS (and iOS) and Windows: where
//! files live and how to open a link or folder.

use std::ffi::OsStr;
use std::path::PathBuf;

pub fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    PathBuf::from(std::env::var_os(var).unwrap_or_default())
}

/// Windows's folder for programs' files, %APPDATA%.
fn app_data() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| home().join("AppData/Roaming"))
}

/// Where app data lives: ~/.local/share on Linux, ~/Library/Application Support on macOS,
/// %APPDATA% on Windows.
pub fn data_home() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(d);
    }
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        home().join("Library/Application Support")
    } else if cfg!(windows) {
        app_data()
    } else {
        home().join(".local/share")
    }
}

/// Where settings live: ~/.config on Linux, ~/Library/Application Support on macOS,
/// %APPDATA% on Windows.
pub fn config_home() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(d);
    }
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        home().join("Library/Application Support")
    } else if cfg!(windows) {
        app_data()
    } else {
        home().join(".config")
    }
}

/// The user's music folder.
pub fn music_dir() -> PathBuf {
    let home = home();
    if cfg!(target_os = "linux") {
        if let Some(p) = std::process::Command::new("xdg-user-dir")
            .arg("MUSIC")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| !p.as_os_str().is_empty() && *p != home)
        {
            return p;
        }
    }
    home.join("Music")
}

/// Opens a web link or a folder the way the desktop does.
pub fn open(target: impl AsRef<OsStr>) {
    let cmd = if cfg!(any(target_os = "macos", target_os = "ios")) {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(cmd).arg(target).spawn();
}

#[cfg(test)]
mod tests {
    #[test]
    fn folders_exist_on_this_system() {
        assert!(super::home().is_dir());
        if cfg!(windows) {
            assert!(super::app_data().is_dir());
        }
    }
}
