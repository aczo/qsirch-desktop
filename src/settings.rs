//! Persistent application settings (no secrets).
//!
//! Connection parameters and font sizes live in the per-OS config directory
//! (see [`crate::platform::config_dir`]: `~/.config/qsirch-desktop` on unix,
//! `%APPDATA%\qsirch-desktop` on Windows). The password is never part of this
//! file; its storage is platform-specific and lives in the `platform` module.

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::platform;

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
    /// Write the plaintext fallback file when the keyring is unavailable.
    /// Off = password is session-only in that case.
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

fn config_path() -> PathBuf {
    platform::config_dir().join("config.json")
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
        let dir = platform::config_dir();
        fs::create_dir_all(&dir)?;
        fs::write(
            config_path(),
            serde_json::to_string_pretty(self).unwrap_or_default(),
        )
    }
}