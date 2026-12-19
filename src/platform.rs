//! Per-OS password storage and OS-specific paths.
//!
//! The shared contract used by the rest of the app lives here:
//! [`load_password`], [`save_password`], [`clear_password`] and the plaintext
//! fallback file. Each operating system implements the small [`Backend`]
//! trait in its own module (`linux.rs`, `windows.rs`, `other.rs`), so all
//! OS specifics stay in one place per platform while the core stays common.

use std::fs;
use std::io;
use std::io::Write;
use std::path::PathBuf;

/// A platform's secure storage for the NAS password.
pub trait Backend {
    /// Human-readable backend name, shown in the settings window.
    fn name() -> &'static str;
    /// The stored password, or `Ok(None)` when nothing is stored yet.
    fn read() -> Result<Option<String>, String>;
    /// Store (or replace) the password.
    fn write(password: &str) -> Result<(), String>;
    /// Remove whatever is stored.
    fn delete() -> Result<(), String>;
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::LinuxBackend as BackendImpl;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows::WindowsBackend as BackendImpl;

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
mod other;
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
use other::OtherBackend as BackendImpl;

#[cfg(unix)]
pub const BACKEND_FILE: &str = "fallback file (mode 0600) in the config directory";
#[cfg(not(unix))]
pub const BACKEND_FILE: &str = "fallback plaintext file in the config directory";
pub const BACKEND_NONE: &str = "not stored";

/// Per-OS configuration directory (config file, fallback password file).
pub fn config_dir() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    #[cfg(not(windows))]
    let base = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let suffix = if cfg!(windows) {
        PathBuf::from("qsirch-desktop")
    } else {
        PathBuf::from(".config").join("qsirch-desktop")
    };
    PathBuf::from(base).join(suffix)
}

fn password_path() -> PathBuf {
    config_dir().join("password")
}

fn file_password() -> String {
    fs::read_to_string(password_path())
        .unwrap_or_default()
        .trim_end_matches('\n')
        .to_string()
}

fn write_password_file(password: &str) -> io::Result<()> {
    let dir = config_dir();
    fs::create_dir_all(&dir)?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(password_path())?;
    file.write_all(password.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// Load the stored password from the OS keyring, falling back to the
/// plaintext file when the keyring cannot answer.
/// Returns (password, backend description, keyring error if any).
pub fn load_password() -> (String, &'static str, Option<String>) {
    match BackendImpl::read() {
        Ok(Some(pw)) => (pw, BackendImpl::name(), None),
        Ok(None) => {
            // Nothing stored yet: normal first run.
            let pw = file_password();
            let backend = if pw.is_empty() {
                BackendImpl::name()
            } else {
                BACKEND_FILE
            };
            (pw, backend, None)
        }
        Err(e) => {
            eprintln!("keyring read failed ({e}); trying file fallback");
            let pw = file_password();
            let backend = if pw.is_empty() {
                BackendImpl::name()
            } else {
                BACKEND_FILE
            };
            (pw, backend, Some(e))
        }
    }
}

/// Store the password securely. Returns
/// (backend description, keyring error if the keyring attempt failed).
/// With `allow_file` false a failed keyring leaves the password un-stored
/// (session-only) instead of writing the plaintext fallback.
pub fn save_password(password: &str, allow_file: bool) -> (&'static str, Option<String>) {
    let fallback = |kerr: Option<String>| -> (&'static str, Option<String>) {
        if !allow_file {
            return (BACKEND_NONE, kerr);
        }
        match write_password_file(password) {
            Ok(()) => (BACKEND_FILE, kerr),
            Err(e) => {
                eprintln!("could not store password: {e}");
                (BACKEND_NONE, kerr)
            }
        }
    };
    match BackendImpl::write(password) {
        Ok(()) => {
            // Drop a stale plaintext fallback copy, if any.
            let _ = fs::remove_file(password_path());
            (BackendImpl::name(), None)
        }
        Err(e) => fallback(Some(e)),
    }
}

/// Remove the stored password from every backend.
pub fn clear_password() {
    let _ = BackendImpl::delete();
    let _ = fs::remove_file(password_path());
}