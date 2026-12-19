//! Fallback backend for platforms without a system keyring integration.
//! The password stays session-only (or in the plaintext fallback file when
//! the settings allow it); the settings window reports the limitation.

use super::Backend;

pub struct OtherBackend;

impl Backend for OtherBackend {
    fn name() -> &'static str {
        "no system keyring on this platform"
    }

    fn read() -> Result<Option<String>, String> {
        Ok(None)
    }

    fn write(_password: &str) -> Result<(), String> {
        Err("password storage is not supported on this platform".into())
    }

    fn delete() -> Result<(), String> {
        Ok(())
    }
}