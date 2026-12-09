//! The two message buses, opened once and shared. Every caller treats "no
//! bus" as "that feature isn't here": a minimal session has none.

use std::sync::OnceLock;
use std::time::Duration;
use zbus::blocking::connection::Builder;
use zbus::blocking::Connection;
use zbus::zvariant::OwnedValue;

// A service that never answers must not hold the UI thread for zbus's
// default 25 seconds.
const ANSWER_WITHIN: Duration = Duration::from_secs(4);

fn open(builder: zbus::Result<Builder<'static>>) -> Option<Connection> {
    builder.ok()?.method_timeout(ANSWER_WITHIN).build().ok()
}

/// The user's session bus: notifications, the keyring, the desktop shell.
pub fn session() -> Option<&'static Connection> {
    static BUS: OnceLock<Option<Connection>> = OnceLock::new();
    BUS.get_or_init(|| open(Builder::session())).as_ref()
}

/// The system bus: logind.
pub fn system() -> Option<&'static Connection> {
    static BUS: OnceLock<Option<Connection>> = OnceLock::new();
    BUS.get_or_init(|| open(Builder::system())).as_ref()
}

pub fn property<T: TryFrom<OwnedValue>>(bus: &Connection, service: &str, path: &str, interface: &str, name: &str) -> Option<T> {
    let reply = bus.call_method(Some(service), path, Some("org.freedesktop.DBus.Properties"), "Get", &(interface, name)).ok()?;
    let body = reply.body();
    let value: OwnedValue = body.deserialize().ok()?;
    T::try_from(value).ok()
}
