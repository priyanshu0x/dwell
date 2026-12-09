//! Secrets in the desktop's keyring, over the Secret Service API that GNOME
//! Keyring, KWallet (5.97 and later) and KeePassXC all speak. It is what
//! Credential Manager is on Windows: encrypted at rest with the login
//! password, unlocked at login.
//!
//! No keyring running means no secret is saved, and the error says so.
//! There is deliberately no fallback to a file: a token in plain text under
//! ~/.config is exactly what settings.json's `{"secret": ...}` exists to
//! avoid.
//!
//! The session is "plain": values cross the session bus unencrypted. The bus
//! is a socket only this user can open, and the other choice (a
//! Diffie-Hellman session) needs big-number and AES crates to hide the value
//! from a process that could simply ask the keyring for it too.

use std::collections::HashMap;
use std::sync::Mutex;
use zbus::blocking::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const SERVICE: &str = "org.freedesktop.secrets";
const PATH: &str = "/org/freedesktop/secrets";
const SERVICE_API: &str = "org.freedesktop.Secret.Service";
const ITEM_API: &str = "org.freedesktop.Secret.Item";
const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";

const NO_KEYRING: &str = "no keyring is running, so Dwell can't keep secrets on this system. Install and unlock GNOME Keyring, KWallet or KeePassXC (anything that offers the Secret Service), then try again";
const LOCKED: &str = "the keyring is locked. Unlock it (a prompt may have opened), then try again";

/// `(session, parameters, value, content type)`, as the API defines it.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

struct Keyring {
    bus: &'static Connection,
    session: OwnedObjectPath,
}

fn failed(what: &str, error: zbus::Error) -> String {
    match error {
        // The bus is there but nothing owns the name.
        zbus::Error::MethodError(name, _, _) if name.as_str().ends_with("ServiceUnknown") || name.as_str().ends_with("NameHasNoOwner") => NO_KEYRING.to_string(),
        zbus::Error::MethodError(name, _, _) if name.as_str().ends_with("IsLocked") => LOCKED.to_string(),
        other => format!("the keyring {what} failed ({other})"),
    }
}

impl Keyring {
    fn open() -> Result<Keyring, String> {
        // The session is kept: it lasts as long as the bus connection.
        static SESSION: Mutex<Option<OwnedObjectPath>> = Mutex::new(None);
        let bus = super::dbus::session().ok_or_else(|| NO_KEYRING.to_string())?;
        let mut kept = SESSION.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if kept.is_none() {
            let reply = bus.call_method(Some(SERVICE), PATH, Some(SERVICE_API), "OpenSession", &("plain", Value::from(""))).map_err(|error| failed("session", error))?;
            let body = reply.body();
            let (_, session): (OwnedValue, OwnedObjectPath) = body.deserialize().map_err(|error| failed("session", error))?;
            *kept = Some(session);
        }
        Ok(Keyring { bus, session: kept.clone().ok_or_else(|| NO_KEYRING.to_string())? })
    }

    fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(&self, path: &str, api: &str, method: &str, body: &B, what: &str) -> Result<zbus::Message, String> {
        self.bus.call_method(Some(SERVICE), path, Some(api), method, body).map_err(|error| failed(what, error))
    }

    /// Opens the keyring's own unlock prompt and returns: waiting for a
    /// password here would freeze the dashboard until it is typed.
    fn ask_to_unlock(&self, locked: &[OwnedObjectPath]) {
        let Ok(reply) = self.call(PATH, SERVICE_API, "Unlock", &(locked,), "unlock") else {
            return;
        };
        let body = reply.body();
        if let Ok((_, prompt)) = body.deserialize::<(Vec<OwnedObjectPath>, OwnedObjectPath)>() {
            if prompt.as_str() != "/" {
                let _ = self.call(prompt.as_str(), "org.freedesktop.Secret.Prompt", "Prompt", &("",), "unlock");
            }
        }
    }

    /// The items stored for `attributes`, or the locked error.
    fn find(&self, attributes: &HashMap<&str, &str>) -> Result<Vec<OwnedObjectPath>, String> {
        let reply = self.call(PATH, SERVICE_API, "SearchItems", &(attributes,), "search")?;
        let body = reply.body();
        let (open, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = body.deserialize().map_err(|error| failed("search", error))?;
        if open.is_empty() && !locked.is_empty() {
            self.ask_to_unlock(&locked);
            return Err(LOCKED.to_string());
        }
        Ok(open)
    }
}

/// What an item is found by: name and value pairs, as `secret-tool` takes
/// them.
pub type Attributes<'a> = [(&'a str, &'a str)];

fn map<'a>(attributes: &Attributes<'a>) -> HashMap<&'a str, &'a str> {
    attributes.iter().copied().collect()
}

pub fn get(attributes: &Attributes) -> Result<Option<String>, String> {
    let keyring = Keyring::open()?;
    let Some(item) = keyring.find(&map(attributes))?.into_iter().next() else {
        return Ok(None);
    };
    let session: &ObjectPath = &keyring.session;
    let reply = keyring.call(item.as_str(), ITEM_API, "GetSecret", &(session,), "read")?;
    let body = reply.body();
    let (secret,): (Secret,) = body.deserialize().map_err(|error| failed("read", error))?;
    String::from_utf8(secret.2).map(Some).map_err(|_| "stored secret is not UTF-8".to_string())
}

/// `label` is the name the keyring's own app lists the item under.
pub fn set(label: &str, attributes: &Attributes, value: &str) -> Result<(), String> {
    let keyring = Keyring::open()?;
    let properties: HashMap<&str, Value> = HashMap::from([
        ("org.freedesktop.Secret.Item.Label", Value::from(label)),
        ("org.freedesktop.Secret.Item.Attributes", Value::from(map(attributes))),
    ]);
    let session: &ObjectPath = &keyring.session;
    let secret = (session, Vec::<u8>::new(), value.as_bytes(), "text/plain; charset=utf8");
    // `true`: replace the item with the same attributes.
    let stored = keyring.call(DEFAULT_COLLECTION, "org.freedesktop.Secret.Collection", "CreateItem", &(&properties, &secret, true), "write");
    let reply = match stored {
        Ok(reply) => reply,
        Err(error) if error == LOCKED => {
            if let Ok(collection) = OwnedObjectPath::try_from(DEFAULT_COLLECTION) {
                keyring.ask_to_unlock(&[collection]);
            }
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    let body = reply.body();
    let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = body.deserialize().map_err(|error| failed("write", error))?;
    // A prompt instead of an item: the keyring wants its password first.
    if prompt.as_str() != "/" {
        let _ = keyring.call(prompt.as_str(), "org.freedesktop.Secret.Prompt", "Prompt", &("",), "unlock");
        return Err(LOCKED.to_string());
    }
    Ok(())
}

pub fn delete(attributes: &Attributes) -> Result<(), String> {
    let keyring = Keyring::open()?;
    for item in keyring.find(&map(attributes))? {
        keyring.call(item.as_str(), ITEM_API, "Delete", &(), "delete")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against whatever keyring the session bus has; ignored by default
    /// because that is the developer's real one. `DWELL_TEST_KEYRING` says
    /// what to expect of it: `open` (stores and returns), `locked`, `none`.
    #[test]
    #[ignore]
    fn the_keyring_stores_returns_and_forgets() {
        let one = [("application", "dwell-test-throwaway"), ("id", "round-trip")];
        let other = [("application", "dwell-test-throwaway"), ("id", "other")];
        match std::env::var("DWELL_TEST_KEYRING").as_deref() {
            Ok("locked") => {
                assert_eq!(get(&one), Ok(None));
                assert_eq!(set("Dwell test", &one, "x"), Err(LOCKED.to_string()));
            }
            Ok("none") => {
                assert_eq!(get(&one), Err(NO_KEYRING.to_string()));
                assert_eq!(set("Dwell test", &one, "x"), Err(NO_KEYRING.to_string()));
            }
            _ => {
                assert_eq!(get(&one), Ok(None));
                set("Dwell test", &one, "first").unwrap();
                set("Dwell test", &one, "value with ünïcode").unwrap();
                set("Dwell test", &other, "kept apart").unwrap();
                assert_eq!(get(&one).unwrap().as_deref(), Some("value with ünïcode"));
                assert_eq!(get(&[("application", "someone-else"), ("id", "round-trip")]), Ok(None));
                delete(&one).unwrap();
                delete(&one).unwrap();
                assert_eq!(get(&one), Ok(None));
                assert_eq!(get(&other).unwrap().as_deref(), Some("kept apart"));
                delete(&other).unwrap();
            }
        }
    }
}
