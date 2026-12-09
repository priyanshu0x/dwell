//! Secrets (API tokens, private calendar URLs) live in Windows Credential
//! Manager (on Linux: the desktop keyring, src/unix/secret_service.rs),
//! never in settings.json. Settings only hold a reference,
//! `{"secret": "<id>"}`, so the file can be shared or synced without leaking
//! anything. Credential Manager encrypts per user with DPAPI and is what the
//! Kotlin app already used, so its entries can be read during migration.

use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;

pub trait SecretStore {
    /// `Ok(None)` when no secret is stored under `id`.
    fn get(&self, id: &str) -> Result<Option<String>, String>;
    fn set(&self, id: &str, value: &str) -> Result<(), String>;
    /// Deleting a missing secret is not an error.
    fn delete(&self, id: &str) -> Result<(), String>;
}

/// What to call the place secrets are kept, in text the user reads.
pub const KEPT_IN: &str = if cfg!(windows) { "Windows Credential Manager" } else { "your keyring" };
/// The same, to start a sentence with.
pub const STORE: &str = if cfg!(windows) { "Windows Credential Manager" } else { "The keyring" };

/// The settings-file form of a secret: an object naming the stored entry.
pub fn reference(id: &str) -> Value {
    json!({ "secret": id })
}

/// The id inside a `{"secret": "<id>"}` reference.
pub fn referenced_id(value: &Value) -> Option<&str> {
    value.as_object()?.get("secret")?.as_str()
}

/// Reads a secret named by a reference. Plain strings are returned as-is so
/// a value typed into settings.json by hand works before it is sealed.
pub fn resolve(store: &dyn SecretStore, value: &Value) -> Result<Option<String>, String> {
    match value {
        Value::String(text) => Ok(Some(text.clone())),
        other => match referenced_id(other) {
            Some(id) => store.get(id),
            None => Ok(None),
        },
    }
}

/// Test double, and the store used by `--dev` runs so they never write to
/// Credential Manager.
#[derive(Default)]
pub struct MemoryStore {
    entries: RefCell<BTreeMap<String, String>>,
}

impl MemoryStore {
    #[cfg(test)]
    pub fn with(entries: &[(&str, &str)]) -> MemoryStore {
        let store = MemoryStore::default();
        for (id, value) in entries {
            store.entries.borrow_mut().insert(id.to_string(), value.to_string());
        }
        store
    }

    #[cfg(test)]
    pub fn ids(&self) -> Vec<String> {
        self.entries.borrow().keys().cloned().collect()
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.entries.borrow().get(id).cloned())
    }

    fn set(&self, id: &str, value: &str) -> Result<(), String> {
        self.entries.borrow_mut().insert(id.to_string(), value.to_string());
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        self.entries.borrow_mut().remove(id);
        Ok(())
    }
}

/// A store that has nothing and accepts nothing: used for the Kotlin side of
/// a `--dev` migration preview, which must not touch Credential Manager.
pub struct NoSecrets;

impl SecretStore for NoSecrets {
    fn get(&self, _id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn set(&self, _id: &str, _value: &str) -> Result<(), String> {
        Err("secrets are not stored in this mode".to_string())
    }

    fn delete(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Generic credentials in Windows Credential Manager, named `<prefix><id>`.
pub struct CredentialStore {
    prefix: String,
}

/// Credential Manager's limit for a generic credential's blob.
#[cfg(windows)]
const MAX_BLOB_BYTES: usize = 5 * 512;

impl CredentialStore {
    /// Dwell's own entries, `Dwell:<id>`. `DWELL_SECRET_NAMESPACE` renames the
    /// prefix so tests and portable installs can keep separate entries.
    pub fn dwell() -> CredentialStore {
        let namespace = std::env::var("DWELL_SECRET_NAMESPACE")
            .ok()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Dwell".to_string());
        CredentialStore { prefix: format!("{namespace}:") }
    }

    /// The Kotlin app's entries (`ScreenSaverApp:<id>`); read during migration only.
    pub fn kotlin() -> CredentialStore {
        CredentialStore { prefix: "ScreenSaverApp:".to_string() }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn target(&self, id: &str) -> Vec<u16> {
        format!("{}{id}", self.prefix).encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(windows)]
impl SecretStore for CredentialStore {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
        use windows_sys::Win32::Security::Credentials::{CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC};
        let target = self.target(id);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 {
                let code = GetLastError();
                return if code == ERROR_NOT_FOUND { Ok(None) } else { Err(format!("Credential Manager read failed ({code})")) };
            }
            let credential = &*found;
            let bytes = if credential.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize).to_vec()
            };
            CredFree(found as *const _);
            // Both apps store UTF-8; anything else is not a secret we wrote.
            String::from_utf8(bytes).map(Some).map_err(|_| "stored secret is not UTF-8".to_string())
        }
    }

    fn set(&self, id: &str, value: &str) -> Result<(), String> {
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::Security::Credentials::{
            CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
        };
        if value.len() > MAX_BLOB_BYTES {
            return Err(format!("secret is longer than Credential Manager's {MAX_BLOB_BYTES}-byte limit"));
        }
        let mut target = self.target(id);
        let mut user: Vec<u16> = "Dwell".encode_utf16().chain(std::iter::once(0)).collect();
        let mut blob = value.as_bytes().to_vec();
        unsafe {
            let mut credential: CREDENTIALW = std::mem::zeroed();
            credential.Type = CRED_TYPE_GENERIC;
            credential.TargetName = target.as_mut_ptr();
            credential.UserName = user.as_mut_ptr();
            credential.CredentialBlobSize = blob.len() as u32;
            credential.CredentialBlob = blob.as_mut_ptr();
            // Local machine, not enterprise roaming: a token should not
            // follow the account to machines Dwell isn't installed on.
            credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
            if CredWriteW(&credential, 0) == 0 {
                return Err(format!("Credential Manager write failed ({})", GetLastError()));
            }
        }
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
        use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
        let target = self.target(id);
        unsafe {
            if CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) == 0 {
                let code = GetLastError();
                if code != ERROR_NOT_FOUND {
                    return Err(format!("Credential Manager delete failed ({code})"));
                }
            }
        }
        Ok(())
    }
}

/// The desktop keyring. An item is found by its attributes: the Kotlin
/// app's are the ones it gave `secret-tool` (`application ScreenSaverApp
/// id <id>`), so its entries can be read during migration here too.
#[cfg(all(unix, not(target_os = "macos")))]
impl CredentialStore {
    fn namespace(&self) -> &str {
        self.prefix.trim_end_matches(':')
    }

    fn attributes<'a>(&'a self, id: &'a str) -> Vec<(&'a str, &'a str)> {
        match self.namespace() {
            "ScreenSaverApp" => vec![("application", "ScreenSaverApp"), ("id", id)],
            namespace => vec![("application", "dwell"), ("namespace", namespace), ("id", id)],
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl SecretStore for CredentialStore {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        crate::win::secret_service::get(&self.attributes(id))
    }

    fn set(&self, id: &str, value: &str) -> Result<(), String> {
        // Named as Credential Manager names them, so the guide's "entries
        // that start with Dwell:" is true in the keyring's app too.
        crate::win::secret_service::set(&format!("{}{id}", self.prefix), &self.attributes(id), value)
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        crate::win::secret_service::delete(&self.attributes(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_round_trip() {
        let value = reference("todos.apiToken");
        assert_eq!(value, json!({ "secret": "todos.apiToken" }));
        assert_eq!(referenced_id(&value), Some("todos.apiToken"));
        assert_eq!(referenced_id(&json!("plain")), None);
        assert_eq!(referenced_id(&json!({ "secret": 3 })), None);
    }

    #[test]
    fn resolve_reads_references_and_passes_plain_text() {
        let store = MemoryStore::with(&[("calendar.icsUrl", "https://example.invalid/a.ics")]);
        assert_eq!(resolve(&store, &reference("calendar.icsUrl")).unwrap().as_deref(), Some("https://example.invalid/a.ics"));
        assert_eq!(resolve(&store, &reference("missing")).unwrap(), None);
        assert_eq!(resolve(&store, &json!("typed by hand")).unwrap().as_deref(), Some("typed by hand"));
        assert_eq!(resolve(&store, &json!(true)).unwrap(), None);
    }

    #[test]
    fn memory_store_set_get_delete() {
        let store = MemoryStore::default();
        assert_eq!(store.get("a").unwrap(), None);
        store.set("a", "1").unwrap();
        assert_eq!(store.get("a").unwrap().as_deref(), Some("1"));
        store.delete("a").unwrap();
        store.delete("a").unwrap();
        assert_eq!(store.get("a").unwrap(), None);
    }

    #[test]
    fn credential_targets_are_prefixed() {
        let kotlin = CredentialStore::kotlin();
        let target = String::from_utf16_lossy(&kotlin.target("weather.apiKey"));
        assert_eq!(target.trim_end_matches('\0'), "ScreenSaverApp:weather.apiKey");
    }

    /// Touches the real Credential Manager with a throwaway entry and removes
    /// it again. Ignored by default; run with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn credential_manager_round_trip() {
        let store = CredentialStore { prefix: "DwellTestThrowaway:".to_string() };
        let id = "round-trip";
        store.set(id, "value with ünïcode").unwrap();
        assert_eq!(store.get(id).unwrap().as_deref(), Some("value with ünïcode"));
        store.delete(id).unwrap();
        assert_eq!(store.get(id).unwrap(), None);
    }
}
