//! Persistent settings and secure password storage.
//!
//! Connection parameters and font sizes live in `~/.config/qsirch-desktop/config.json`.
//! The password is *not* part of that file: it is stored in the OS keyring
//! (Secret Service — gnome-keyring / KWallet). When no keyring is available or
//! unlocked, a fallback file with mode 0600 in the same directory is used and
//! the settings window reports which backend is in effect.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::io::Write;

use secret_service::blocking::SecretService;
use secret_service::EncryptionType;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

const KEYRING_SERVICE: &str = "qsirch-desktop";
const KEYRING_USER: &str = "password";

fn ss_create_attrs() -> HashMap<&'static str, &'static str> {
    HashMap::from([("service", KEYRING_SERVICE), ("user", KEYRING_USER)])
}

/// Search attributes: service only, so items created by this app
/// (`user` attr) and by the old keyring crate (`username` attr) both match;
/// the user is then verified from the item's attributes.
fn ss_search_attrs() -> HashMap<&'static str, &'static str> {
    HashMap::from([("service", KEYRING_SERVICE)])
}

/// First item whose user attribute matches KEYRING_USER.
fn pick_item<'a>(
    items: impl Iterator<Item = secret_service::blocking::Item<'a>>,
) -> Option<secret_service::blocking::Item<'a>> {
    for it in items {
        let attrs = it.get_attributes().ok();
        let user_ok = attrs
            .as_ref()
            .map(|a| {
                a.get("user").map(|v| v == KEYRING_USER).unwrap_or(true)
                    || a.get("username").map(|v| v == KEYRING_USER).unwrap_or(true)
            })
            .unwrap_or(true);
        if user_ok {
            return Some(it);
        }
    }
    None
}

fn file_password() -> String {
    fs::read_to_string(password_path())
        .unwrap_or_default()
        .trim_end_matches('\n')
        .to_string()
}

const SS_LABEL: &str = "qsirch-desktop password";
const SS_CONTENT: &str = "text/plain";
const BACKEND_KEYRING: &str = "OS keyring (Secret Service)";
const BACKEND_FILE: &str = "fallback file ~/.config/qsirch-desktop/password (mode 0600)";
pub const BACKEND_NONE: &str = "not stored";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Settings {
    pub url: String,
    pub user: String,
    pub insecure: bool,
    /// Base UI font size in points.
    pub ui_font_size: f32,
    /// Results-table font size in points.
    pub table_font_size: f32,
    /// Dark (true) or light (false) visuals.
    #[serde(default = "default_dark_mode")]
    pub dark_mode: bool,
    /// Write the plaintext 0600 fallback file when the keyring is
    /// unavailable. Off = password is session-only in that case.
    #[serde(default = "default_allow_password_file")]
    pub allow_password_file: bool,
}

fn default_allow_password_file() -> bool {
    true
}

fn default_dark_mode() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            url: String::new(),
            user: String::new(),
            insecure: false,
            ui_font_size: 13.0,
            table_font_size: 13.0,
            dark_mode: default_dark_mode(),
            allow_password_file: default_allow_password_file(),
        }
    }
}

fn config_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".config").join("qsirch-desktop")
}

fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

fn password_path() -> PathBuf {
    config_dir().join("password")
}

impl Settings {
    /// Load saved settings; falls back to defaults when missing or corrupt.
    pub fn load() -> Self {
        fs::read_to_string(config_path())
            .ok()
            .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let dir = config_dir();
        fs::create_dir_all(&dir)?;
        fs::write(
            config_path(),
            serde_json::to_string_pretty(self).unwrap_or_default(),
        )
    }
}

/// Load the stored password from the OS keyring (Secret Service), falling
/// back to the plaintext file when the keyring cannot answer.
/// Returns (password, backend description, keyring error if any).
pub fn load_password() -> (String, &'static str, Option<String>) {
    let ss = match SecretService::connect(EncryptionType::Dh) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("keyring connect failed ({e}); trying file fallback");
            let pw = file_password();
            let backend = if pw.is_empty() { BACKEND_KEYRING } else { BACKEND_FILE };
            return (pw, backend, Some(e.to_string()));
        }
    };
    let found = match ss.search_items(ss_search_attrs()) {
        Ok(r) => pick_item(r.unlocked.into_iter().chain(r.locked)),
        Err(e) => {
            eprintln!("keyring search failed ({e}); trying file fallback");
            let pw = file_password();
            let backend = if pw.is_empty() { BACKEND_KEYRING } else { BACKEND_FILE };
            return (pw, backend, Some(e.to_string()));
        }
    };
    match found {
        Some(item) => match item.ensure_unlocked().and_then(|_| item.get_secret()) {
            Ok(bytes) => (String::from_utf8_lossy(&bytes).into_owned(), BACKEND_KEYRING, None),
            Err(e) => {
                eprintln!("keyring read failed ({e}); trying file fallback");
                let pw = file_password();
                let backend = if pw.is_empty() { BACKEND_KEYRING } else { BACKEND_FILE };
                (pw, backend, Some(e.to_string()))
            }
        },
        None => {
            // Nothing stored yet: normal first run.
            let pw = file_password();
            let backend = if pw.is_empty() { BACKEND_KEYRING } else { BACKEND_FILE };
            (pw, backend, None)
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
    let ss = match SecretService::connect(EncryptionType::Dh) {
        Ok(s) => s,
        Err(e) => return fallback(Some(e.to_string())),
    };
    let existing = ss
        .search_items(ss_search_attrs())
        .ok()
        .and_then(|r| pick_item(r.unlocked.into_iter().chain(r.locked)));
    let stored = if let Some(item) = existing {
        item.ensure_unlocked()
            .and_then(|_| item.set_secret(password.as_bytes(), SS_CONTENT))
    } else {
        // No item yet: pick a collection — default alias first, then any
        // unlocked one, then the first (unlocking it if needed).
        let col: Option<secret_service::blocking::Collection> =
            match ss.get_default_collection() {
                Ok(c) => Some(c),
                Err(_) => {
                    let mut chosen = None;
                    if let Ok(mut cols) = ss.get_all_collections() {
                        if !cols.is_empty() {
                            let idx = cols
                                .iter()
                                .position(|c| !c.is_locked().unwrap_or(true))
                                .unwrap_or(0);
                            let c = cols.remove(idx);
                            if c.ensure_unlocked().is_ok() {
                                chosen = Some(c);
                            }
                        }
                    }
                    chosen
                }
            };
        match col {
            Some(c) => c
                .ensure_unlocked()
                .and_then(|_| c.create_item(SS_LABEL, ss_create_attrs(), password.as_bytes(), true, SS_CONTENT))
                .map(|_| ()),
            None => return fallback(Some("no keyring collection available".into())),
        }
    };
    match stored {
        Ok(()) => {
            // Drop a stale plaintext fallback copy, if any.
            let _ = fs::remove_file(password_path());
            (BACKEND_KEYRING, None)
        }
        Err(e) => fallback(Some(e.to_string())),
    }
}

/// Remove the stored password from every backend.
pub fn clear_password() {
    if let Ok(ss) = SecretService::connect(EncryptionType::Dh) {
        if let Ok(r) = ss.search_items(ss_search_attrs()) {
            for item in r.unlocked.into_iter().chain(r.locked) {
                let _ = item.delete();
            }
        }
    }
    let _ = fs::remove_file(password_path());
}

fn write_password_file(password: &str) -> io::Result<()> {
    let dir = config_dir();
    fs::create_dir_all(&dir)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(password_path())?;
    file.write_all(password.as_bytes())?;
    file.sync_all()?;
    Ok(())
}
