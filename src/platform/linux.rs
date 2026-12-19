//! Linux backend: freedesktop Secret Service (gnome-keyring, KWallet,
//! KeePassXC ...), spoken over D-Bus with the `secret-service` crate.

use std::collections::HashMap;

use secret_service::blocking::{Collection, Item, SecretService};
use secret_service::EncryptionType;

use super::Backend;

const SERVICE: &str = "qsirch-desktop";
const USER: &str = "password";
const LABEL: &str = "qsirch-desktop password";
const CONTENT: &str = "text/plain";

/// Search attributes: service only, so items created by this app
/// (`user` attr) and by the old keyring crate (`username` attr) both match;
/// the user is then verified from the item's attributes. Note that gnome-
/// keyring stores such legacy items with *hashed* attributes
/// (`gkr:compat:hashed:*`) — the plaintext lookup then finds nothing and
/// [`pick_item`]'s lenient default accepts the item.
fn search_attrs() -> HashMap<&'static str, &'static str> {
    HashMap::from([("service", SERVICE)])
}

fn create_attrs() -> HashMap<&'static str, &'static str> {
    HashMap::from([("service", SERVICE), ("user", USER)])
}

/// First item whose user attribute matches [`USER`].
fn pick_item<'i>(items: impl Iterator<Item = Item<'i>>) -> Option<Item<'i>> {
    for it in items {
        let attrs = it.get_attributes().ok();
        let user_ok = attrs
            .as_ref()
            .map(|a| {
                a.get("user").map(|v| v == USER).unwrap_or(true)
                    || a.get("username").map(|v| v == USER).unwrap_or(true)
            })
            .unwrap_or(true);
        if user_ok {
            return Some(it);
        }
    }
    None
}

/// Unlock when needed. The crate's `ensure_unlocked()` only *reports* the
/// lock state (it returns an "object locked" error); the actual unlock —
/// which may prompt for the keyring password — is `unlock()`.
fn unlock_item(item: &Item) -> Result<(), String> {
    if item.is_locked().map_err(|e| e.to_string())? {
        item.unlock().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn unlock_collection(collection: &Collection) -> Result<(), String> {
    if collection.is_locked().map_err(|e| e.to_string())? {
        collection.unlock().map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub struct LinuxBackend;

impl Backend for LinuxBackend {
    fn name() -> &'static str {
        "OS keyring (Secret Service)"
    }

    fn read() -> Result<Option<String>, String> {
        let ss = SecretService::connect(EncryptionType::Dh).map_err(|e| e.to_string())?;
        let found = match ss.search_items(search_attrs()) {
            Ok(r) => pick_item(r.unlocked.into_iter().chain(r.locked)),
            Err(e) => return Err(e.to_string()),
        };
        match found {
            Some(item) => {
                unlock_item(&item)?;
                let bytes = item.get_secret().map_err(|e| e.to_string())?;
                Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
            }
            None => Ok(None),
        }
    }

    fn write(password: &str) -> Result<(), String> {
        let ss = SecretService::connect(EncryptionType::Dh).map_err(|e| e.to_string())?;
        let existing = ss
            .search_items(search_attrs())
            .map_err(|e| e.to_string())?;
        if let Some(item) = pick_item(existing.unlocked.into_iter().chain(existing.locked)) {
            unlock_item(&item)?;
            return item
                .set_secret(password.as_bytes(), CONTENT)
                .map_err(|e| e.to_string());
        }
        // No item yet: pick a collection — default alias first, then any
        // unlocked one, then the first (unlocking it if needed).
        let col = match ss.get_default_collection() {
            Ok(c) => Some(c),
            Err(_) => {
                let mut cols = ss.get_all_collections().map_err(|e| e.to_string())?;
                if cols.is_empty() {
                    return Err("no keyring collection available".into());
                }
                let idx = cols
                    .iter()
                    .position(|c| !c.is_locked().unwrap_or(true))
                    .unwrap_or(0);
                let c = cols.remove(idx);
                unlock_collection(&c)?;
                Some(c)
            }
        };
        let col = col.ok_or("no keyring collection available")?;
        unlock_collection(&col)?;
        col.create_item(LABEL, create_attrs(), password.as_bytes(), true, CONTENT)
            .map_err(|e| e.to_string())
            .map(|_| ())
    }

    fn delete() -> Result<(), String> {
        if let Ok(ss) = SecretService::connect(EncryptionType::Dh) {
            if let Ok(r) = ss.search_items(search_attrs()) {
                for item in r.unlocked.into_iter().chain(r.locked) {
                    // Item::delete() refuses locked items; unlock first.
                    let _ = unlock_item(&item);
                    let _ = item.delete();
                }
            }
        }
        Ok(())
    }
}