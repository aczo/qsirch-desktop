//! Windows backend: the Windows Credential Manager, via the `keyring` crate.

use keyring::{Entry, Error};

use super::Backend;

const SERVICE: &str = "qsirch-desktop";
const USER: &str = "password";

fn entry() -> Result<Entry, String> {
    Entry::new(SERVICE, USER).map_err(|e| e.to_string())
}

pub struct WindowsBackend;

impl Backend for WindowsBackend {
    fn name() -> &'static str {
        "Windows Credential Manager"
    }

    fn read() -> Result<Option<String>, String> {
        match entry()?.get_password() {
            Ok(pw) => Ok(Some(pw)),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn write(password: &str) -> Result<(), String> {
        entry()?.set_password(password).map_err(|e| e.to_string())
    }

    fn delete() -> Result<(), String> {
        match entry()?.delete_credential() {
            Ok(()) => Ok(()),
            Err(Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}