//! Per-user Linux installation and session controls. Login and the tray
//! share a single XDG autostart entry. The supervisor owns the daemon lock.

use super::{
    autostart_file, control_socket, daemon_running, desktop_quote, runtime_dir, signal,
    spawn_listener, write_autostart, XDG_APP_ID,
};
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

pub fn bin_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/bin"))
}

fn data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))
}

pub fn enable_login_for(exe: &Path) -> bool {
    autostart_file().is_some_and(|file| write_autostart(&file, Some(exe)))
}

fn launcher(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Dwell\nComment=Idle-triggered desktop dashboard\nExec={} --show\nIcon={XDG_APP_ID}\nTerminal=false\nCategories=Utility;\nStartupNotify=false\n",
        desktop_quote(exe)
    )
}

const ICON: &[u8] = include_bytes!("../../ui/icons/app.png");
const ICON_PATH: &str = "icons/hicolor/512x512/apps/dwell.png";
const SHORTCUT: &str = "applications/dwell.desktop";

// Desktop icon caches watch the theme root. Replacing a PNG several
// directories below it otherwise leaves a previous cache looking current.
fn refresh_icon_theme(base: &Path) {
    let theme = base.join("icons/hicolor");
    if let Err(error) =
        fs::File::open(&theme).and_then(|dir| dir.set_modified(std::time::SystemTime::now()))
    {
        crate::complain(&format!(
            "Could not refresh icons in {}: {error}\n",
            theme.display()
        ));
    }
}

pub fn install_launcher(exe: &Path) -> Result<(), String> {
    let base = data_home().ok_or("missing XDG data directory")?;
    for (path, bytes) in [(ICON_PATH, ICON), (SHORTCUT, launcher(exe).as_bytes())] {
        let file = base.join(path);
        fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
        let temp = file.with_extension(format!("tmp-{}", std::process::id()));
        fs::write(&temp, bytes)
            .and_then(|()| fs::rename(&temp, &file))
            .map_err(|e| format!("{}: {e}", file.display()))?;
        if path == ICON_PATH {
            refresh_icon_theme(&base);
        }
    }
    Ok(())
}

pub fn owns_install(exe: &Path) -> bool {
    data_home()
        .and_then(|base| fs::read_to_string(base.join(SHORTCUT)).ok())
        .is_some_and(|s| {
            s.lines().any(|line| {
                line == format!("Exec={} --show", desktop_quote(exe))
                    || line == format!("Exec={} --show", exe.display())
            })
        })
}

pub fn remove_launcher(exe: &Path) -> Result<(), String> {
    let base = data_home().ok_or("missing XDG data directory")?;
    // Keep a replacement icon or a launcher the user has edited.
    for (path, bytes) in [(ICON_PATH, ICON), (SHORTCUT, launcher(exe).as_bytes())] {
        let file = base.join(path);
        if fs::read(&file).is_ok_and(|contents| contents == bytes) {
            fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            if path == ICON_PATH {
                refresh_icon_theme(&base);
            }
        }
    }
    Ok(())
}

pub fn can_start_here() -> bool {
    super::headless()
        || super::wayland_session()
        || std::env::var_os("DISPLAY").is_some_and(|s| !s.is_empty())
}

pub fn detach(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // Only async-signal-safe calls between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

pub fn control_ready() -> bool {
    UnixDatagram::unbound()
        .and_then(|s| s.connect(control_socket()))
        .is_ok()
}

pub fn signal_config() {
    signal(b"config");
}

pub fn spawn_control_listeners(
    config: impl Fn() + Send + 'static,
    quit: impl Fn() + Send + 'static,
) {
    spawn_listener(b"config", config);
    spawn_listener(b"quit", quit);
}

// Older Rust daemons already handle SIGTERM and save their widgets. Locate
// that exact supervisor by its own recovery page AND the held session lock.
// A stale page, a dev window or another user's Dwell must never qualify.
fn supervisor() -> Option<i32> {
    let runtime = runtime_dir();
    let lock = runtime.join("instance.lock");
    fs::read_dir(&runtime).ok()?.flatten().find_map(|entry| {
        let pid: i32 = entry
            .file_name()
            .to_str()?
            .strip_prefix("crumbs.")?
            .parse()
            .ok()?;
        if pid <= 1 {
            return None;
        }
        let owner = fs::read_dir(format!("/proc/{pid}/fd"))
            .ok()?
            .flatten()
            .any(|fd| fs::read_link(fd.path()).is_ok_and(|path| path == lock));
        owner.then_some(pid)
    })
}

pub fn daemon_status() -> String {
    if !daemon_running() {
        return "stopped".into();
    }
    let Some(pid) = supervisor() else {
        return "running".into();
    };
    let version = fs::read(runtime_dir().join(format!("crumbs.{pid}")))
        .ok()
        .and_then(|bytes| crate::recovery::crumb::live_version(&bytes))
        .unwrap_or_else(|| "starting".into());
    format!("running (PID {pid}, {version})")
}

pub fn request_quit() -> Result<(), String> {
    // A pidfd identifies the process even if it exits and its PID is reused.
    if let Some(pid) = supervisor() {
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd >= 0 {
            let handle = unsafe { OwnedFd::from_raw_fd(fd as i32) };
            if supervisor() == Some(pid) {
                let result = unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        handle.as_raw_fd(),
                        libc::SIGTERM,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    )
                };
                if result == 0 {
                    return Ok(());
                }
            }
        }
    }
    // On kernels without pidfds, use the private control socket.
    if daemon_running() {
        signal(b"quit");
    }
    Ok(())
}
