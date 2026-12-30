//! The desktop commands. Internal flags are still used by the supervisor,
//! the login entry and the existing desktop shortcuts.

use crate::{settings::store, update::version, win};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const USAGE: &str = if crate::STORE {
    "\
Dwell Interactive Screensaver · Microsoft Store

  dwell show                 Open the dashboard
  dwell config               Open Settings
  dwell start|stop|restart   Manage the background app
  dwell status               Show the running app, login state and paths
  dwell autostart on|off     Change start at login
  dwell widget ...           Manage widgets
  dwell version [--json]     Show the version

Microsoft Store manages installation and updates. Remove Dwell in Windows Settings.
Press S for Settings, F1 for keys and Esc to hide.
"
} else {
    "\
Dwell · desktop dashboard

  dwell show                Open the dashboard now
  dwell config              Open Settings
  dwell start               Start quietly in the background
  dwell stop                Save and quit
  dwell restart             Restart the background app
  dwell status              Show the running app, login state and paths

  dwell build               Build this checkout in release mode
  dwell install             Install or refresh the app without changing login
  dwell autostart on|off    Turn start at login on or off
  dwell uninstall           Remove the app and keep your data
  dwell dev [layout]        Try a layout in a window without saving

  dwell widget ...          Manage widgets (dwell widget help)
  dwell update ...          Manage releases (dwell update help)
  dwell version [--json]    Show the version and source revision
  dwell help                Show this list

Run cargo setup for the first install from the Rust checkout.
This builds and installs Dwell, starts it now and enables start at login.
With no arguments Dwell starts in the tray or raises the running dashboard.
Use --show or show --debug to stay attached to the terminal.
Use daemon or --daemon for a session manager.
--dev [layout] opens a test window. /s, /c and /p are screensaver modes.
Press S for Settings, F1 for keys and Esc to hide.
"
};

/// Word commands must never accidentally fall through to a tray launch.
pub fn dispatch(args: &mut Vec<String>) -> Option<u32> {
    let command = args.first()?.to_ascii_lowercase();
    if command.starts_with('/') || command.starts_with('-') {
        return None;
    }
    crate::custom::cli::attach_console();
    if matches!(args.get(1).map(String::as_str), Some("--help" | "-h")) {
        crate::say(USAGE);
        return Some(0);
    }
    let debug = args.iter().skip(1).any(|arg| arg == "--debug");
    args.retain(|arg| arg != "--debug");
    // Preserve the old launcher's spellings without making people learn
    // separate verbs for starting a process and changing the login preference.
    let verb = match (command.as_str(), &args[1..]) {
        ("register", []) => "setup",
        ("autostart", []) => "daemon",
        ("autostart", [mode]) if mode == "on" => "autostart on",
        ("autostart", [mode]) if mode == "off" => "autostart off",
        ("autostart", _) => {
            return Some(usage_error(
                "use 'dwell autostart on' or 'dwell autostart off'",
            ))
        }
        ("dev", [layout]) if !layout.starts_with('-') => "dev",
        (verb, []) => verb,
        _ => return Some(usage_error("unexpected arguments")),
    };
    if debug {
        crate::complain(&format!(
            "Dwell {} · {}\n",
            version::current(),
            store::data_dir().display()
        ));
    }
    if let Some(flag) = foreground(verb, debug) {
        args[0] = flag.into();
        return None;
    }
    if !matches!(
        verb,
        "show"
            | "status"
            | "config"
            | "start"
            | "restart"
            | "stop"
            | "build"
            | "install"
            | "setup"
            | "autostart on"
            | "autostart off"
            | "unregister"
            | "uninstall"
    ) {
        return Some(usage_error(&format!("unknown command {command}")));
    }
    Some(match execute(verb) {
        Ok(()) => 0,
        Err(message) => {
            crate::complain(&format!("dwell {verb}: {message}\n"));
            1
        }
    })
}

fn foreground(verb: &str, debug: bool) -> Option<&'static str> {
    match verb {
        "dev" => Some("--dev"),
        "daemon" => Some("--daemon"),
        "show" if debug => Some("--show"),
        _ => None,
    }
}

fn usage_error(problem: &str) -> u32 {
    crate::complain(&format!(
        "dwell: {problem}. Run 'dwell help' for commands.\n"
    ));
    2
}

fn execute(verb: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    match verb {
        "install" | "uninstall" | "unregister" | "setup" | "build" if crate::STORE => Err(
            "Microsoft Store manages this installation. Remove Dwell in Windows Settings.".into(),
        ),
        "autostart on" if crate::STORE => set_login(Some(&exe)),
        "start" => start(&exe, false),
        "show" => start(&exe, true),
        "stop" => stop(),
        "restart" => {
            stop()?;
            start(&exe, false)
        }
        "config" => {
            start(&exe, false)?;
            win::signal_config();
            Ok(())
        }
        "status" => {
            let login = if win::start_at_login_enabled() {
                "enabled"
            } else {
                "disabled"
            };
            let installed = if crate::STORE {
                exe.clone()
            } else {
                destination()?
            };
            crate::say(&format!(
                "Dwell {}\n  Daemon      {}\n  Login       {login}\n  Executable  {}\n  Installed   {}\n  Settings    {}\n",
                version::current(),
                win::daemon_status(),
                exe.display(),
                if installed.is_file() { installed.display().to_string() } else { "no".into() },
                store::data_dir().join(store::SETTINGS_FILE).display(),
            ));
            Ok(())
        }
        "build" => cargo("build"),
        "autostart on" => {
            let target = destination()?;
            if !target.is_file() || (exe != target && !win::owns_install(&target)) {
                return Err("install Dwell first with 'cargo setup'".into());
            }
            set_login(Some(&target))
        }
        "autostart off" => set_login(None),
        "setup" | "install" => {
            let target = destination()?;
            // A source build arrives here as target/release/dwell. Running
            // the installed command should first build the latest checkout.
            if exe == target
                && checkout().is_some()
                && std::env::var_os("DWELL_BUILD_INSTALL").is_none()
            {
                return cargo(verb);
            }
            install(&exe, &target, verb == "setup")
        }
        "unregister" | "uninstall" => {
            let target = destination()?;
            if verb == "uninstall"
                && target.exists()
                && exe != target
                && !win::owns_install(&target)
            {
                return Err(format!(
                    "{} is not a managed Dwell installation",
                    target.display()
                ));
            }
            stop()?;
            set_login(None)?;
            if verb == "uninstall" {
                win::remove_launcher(&target)?;
                if target.exists() {
                    std::fs::remove_file(&target)
                        .map_err(|e| format!("{}: {e}", target.display()))?;
                }
                crate::say("Removed Dwell. Settings and widget data are unchanged.\n");
            }
            Ok(())
        }
        _ => unreachable!(),
    }
}

// Installed developer builds remember their checkout, as the original
// launcher did. Never run a Cargo project selected by the caller's cwd.
// From a different checkout the explicit entry point is cargo setup.
fn checkout() -> Option<&'static Path> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    (root.join("src/cli.rs").is_file()
        && root.join("ui/app.slint").is_file()
        && root.join("Cargo.toml").is_file())
    .then_some(root)
}

fn cargo(verb: &str) -> Result<(), String> {
    let root = checkout().ok_or("run from a Dwell source checkout")?;
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        .arg(if verb == "build" { "build" } else { "run" })
        .args(["--release", "--locked"]);
    if verb != "build" {
        cmd.args(["--", verb]).env("DWELL_BUILD_INSTALL", "1");
    }
    let status = cmd
        .status()
        .map_err(|e| format!("could not run Cargo: {e}"))?;
    if !status.success() {
        return Err(format!("Cargo exited with {status}"));
    }
    Ok(())
}

fn destination() -> Result<PathBuf, String> {
    let dir = std::env::var_os("DWELL_BIN_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(win::bin_dir)
        .ok_or("could not locate your install folder")?;
    let dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
    Ok(dir.join(format!("dwell{}", std::env::consts::EXE_SUFFIX)))
}

// The CLI edits the same preference as the tray. Neither direction should
// interrupt a running dashboard or start a stopped daemon.
fn set_login(exe: Option<&Path>) -> Result<(), String> {
    let ok = match exe {
        Some(target) => win::enable_login_for(target),
        None => win::set_start_at_login(false),
    };
    if !ok {
        return Err("could not change start at login".into());
    }
    crate::say(if exe.is_some() {
        "Start at login enabled.\n"
    } else {
        "Start at login disabled.\n"
    });
    Ok(())
}

fn install(exe: &Path, target: &Path, setup: bool) -> Result<(), String> {
    #[cfg(not(windows))]
    let fresh = !target.exists();
    let running = win::daemon_running();
    if exe != target {
        if target.exists() && !win::owns_install(target) {
            return Err(format!(
                "{} already exists and is not a managed Dwell installation",
                target.display()
            ));
        }
        let dir = target.parent().unwrap();
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let temp = dir.join(format!(".dwell-install-{}", std::process::id()));
        let mut staged = std::fs::File::create_new(&temp).map_err(|e| e.to_string())?;
        let copy = || -> Result<(), String> {
            let mut source = std::fs::File::open(exe).map_err(|e| e.to_string())?;
            std::io::copy(&mut source, &mut staged)
                .map_err(|e| format!("copying {}: {e}", exe.display()))?;
            let mode = source.metadata().map_err(|e| e.to_string())?.permissions();
            staged
                .set_permissions(mode)
                .and_then(|_| staged.sync_all())
                .map_err(|e| e.to_string())?;
            drop(staged);
            if running {
                stop()?;
            }
            if let Err(error) = std::fs::rename(&temp, target) {
                if running {
                    let _ = start(target, false);
                }
                return Err(format!("{}: {error}", target.display()));
            }
            Ok(())
        };
        if let Err(e) = copy() {
            let _ = std::fs::remove_file(temp);
            return Err(e);
        }
    } else if running {
        stop()?;
    }
    win::install_launcher(target)?;
    #[cfg(not(windows))]
    if fresh {
        win::snapshot_install();
    }
    crate::say(&format!("Installed {}\n", target.display()));
    if setup {
        set_login(Some(target))?;
    }
    if running || setup {
        if win::can_start_here() {
            start(target, false)?;
        } else {
            crate::say("No graphical session. Run 'dwell start' from your desktop.\n");
        }
    }
    Ok(())
}

fn start(exe: &Path, show: bool) -> Result<(), String> {
    if win::daemon_running() {
        if show {
            win::signal_show();
        }
        return Ok(());
    }
    if !win::can_start_here() {
        return Err("a graphical session is required".into());
    }
    let mut cmd = Command::new(exe);
    cmd.env_remove("DWELL_BUILD_INSTALL");
    cmd.arg(if show { "--show" } else { "--daemon" })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    win::detach(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if win::daemon_running() && win::control_ready() {
            crate::say("Dwell is running.\n");
            return Ok(());
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!("startup failed ({status})"));
        }
        if Instant::now() >= until {
            return Err("startup timed out. Run 'dwell status' to check the app".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn stop() -> Result<(), String> {
    if !win::daemon_running() {
        return Ok(());
    }
    win::request_quit()?;
    let until = Instant::now() + Duration::from_secs(8);
    while win::daemon_running() {
        if Instant::now() >= until {
            return Err("Dwell is still running. Choose Quit Dwell in the tray and retry".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    crate::say("Dwell stopped.\n");
    Ok(())
}
