//! Runs a custom widget's command: never through a shell, without a console
//! window, in a job object (its children die with it), with a timeout, a
//! cap on output and a minimal environment. Blocking: call it off the UI
//! thread.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MAX_OUTPUT: usize = 1024 * 1024;
const STDERR_TAIL: usize = 4 * 1024;
const JOB_MEMORY_LIMIT: usize = 1024 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Job {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// The whole environment: nothing else of Dwell's is inherited.
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Spawn(String),
    Timeout(Duration),
    TooLarge,
    Exit(i32),
}

#[derive(Debug)]
pub struct Outcome {
    /// Standard output when the command exited with 0.
    pub result: Result<Vec<u8>, Failure>,
    /// The end of standard error, for messages. Never contains more than 4 KB.
    pub stderr_tail: String,
    pub elapsed: Duration,
}

impl Failure {
    /// One line for a tile or a check report, with the stderr tail's last line.
    pub fn describe(&self, stderr_tail: &str) -> String {
        let last = stderr_tail.lines().map(str::trim).filter(|line| !line.is_empty()).last().unwrap_or("");
        let detail = if last.is_empty() { String::new() } else { format!(": {}", clip(last, 160)) };
        match self {
            Failure::Spawn(why) => format!("couldn't start the command: {why}"),
            Failure::Timeout(after) => format!("the command was stopped after {} s without finishing{detail}", after.as_secs()),
            Failure::TooLarge => format!("the command printed more than {} KB; it was stopped", MAX_OUTPUT / 1024),
            Failure::Exit(code) => format!("the command failed (exit code {code}){detail}"),
        }
    }
}

pub fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max).collect();
    cut.push('…');
    cut
}

/// Where a manifest's `command` points: a program on PATH (Windows
/// PowerShell from its fixed location) or a file inside the widget folder.
pub fn resolve_program(command: &str, dir: &Path) -> Result<PathBuf, String> {
    let lower = command.to_ascii_lowercase();
    if lower.ends_with(".bat") || lower.ends_with(".cmd") {
        return Err(format!("\"{command}\" would run through cmd.exe, and Dwell never uses a shell"));
    }
    if command.contains(['/', '\\']) || command.contains(':') {
        let expanded = super::manifest::expand_env(command);
        let given = Path::new(&expanded);
        let path = if given.is_absolute() { given.to_path_buf() } else { dir.join(given) };
        if !path.is_file() {
            return Err(format!("\"{command}\" doesn't exist (looked for {})", path.display()));
        }
        if !given.is_absolute() {
            let inside = match (std::fs::canonicalize(&path), std::fs::canonicalize(dir)) {
                (Ok(file), Ok(folder)) => file.starts_with(folder),
                _ => false,
            };
            if !inside {
                return Err(format!("\"{command}\" leads out of the widget folder"));
            }
        }
        return Ok(path);
    }
    if lower == "powershell" || lower == "powershell.exe" {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        let path = root.join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe");
        return if path.is_file() { Ok(path) } else { Err("Windows PowerShell isn't installed at its usual place".into()) };
    }
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    for folder in std::env::split_paths(&path_var).filter(|folder| folder.is_absolute()) {
        for extension in ["", ".exe", ".com"] {
            let candidate = folder.join(format!("{command}{extension}"));
            if candidate.is_file() && !candidate.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd")) {
                return Ok(candidate);
            }
        }
    }
    Err(format!("there is no program called \"{command}\" on PATH"))
}

/// The variables Windows programs need to work; everything else the daemon
/// has (other apps' tokens included) stays out of widget commands.
/// PSModulePath is left out on purpose: a value inherited from PowerShell 7
/// breaks Windows PowerShell 5.1, which works it out itself.
const PASS_THROUGH: &[&str] = &[
    "SystemRoot", "SystemDrive", "windir", "ComSpec", "PATH", "PATHEXT", "TEMP", "TMP", "USERPROFILE", "USERNAME",
    "USERDOMAIN", "HOMEDRIVE", "HOMEPATH", "APPDATA", "LOCALAPPDATA", "ProgramData", "ProgramFiles", "ProgramFiles(x86)",
    "ProgramW6432", "CommonProgramFiles", "CommonProgramFiles(x86)", "CommonProgramW6432", "PUBLIC", "ALLUSERSPROFILE",
    "COMPUTERNAME", "OS", "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS",
];

pub fn base_env() -> Vec<(String, String)> {
    std::env::vars().filter(|(name, _)| PASS_THROUGH.iter().any(|keep| keep.eq_ignore_ascii_case(name))).collect()
}

/// How a command line is shown to the user (approval screen, check report).
pub fn command_line(program: &Path, args: &[String]) -> String {
    let quote = |text: &str| if text.is_empty() || text.contains([' ', '\t', '"']) { format!("\"{}\"", text.replace('"', "\\\"")) } else { text.to_string() };
    let mut line = quote(&program.display().to_string());
    for arg in args {
        line.push(' ');
        line.push_str(&quote(arg));
    }
    line
}

pub fn run(job: &Job) -> Outcome {
    let started = Instant::now();
    let failed = |failure: Failure| Outcome { result: Err(failure), stderr_tail: String::new(), elapsed: started.elapsed() };
    let jail = match JobObject::new() {
        Ok(jail) => Arc::new(jail),
        Err(why) => return failed(Failure::Spawn(why)),
    };
    let mut command = Command::new(&job.program);
    command
        .args(&job.args)
        .current_dir(&job.cwd)
        .env_clear()
        .envs(job.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return failed(Failure::Spawn(error.to_string())),
    };
    // A child started before this line escapes the job; programs take far
    // longer than that to start anything.
    jail.assign(&child);

    let (done_tx, done_rx) = mpsc::channel::<()>();
    let overflow = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stdout_reader = child.stdout.take().map(|mut pipe| {
        let (jail, overflow, done) = (jail.clone(), overflow.clone(), done_tx.clone());
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let mut chunk = [0u8; 16 * 1024];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        if out.len() + read > MAX_OUTPUT {
                            overflow.store(true, std::sync::atomic::Ordering::SeqCst);
                            jail.terminate();
                            break;
                        }
                        out.extend_from_slice(&chunk[..read]);
                    }
                }
            }
            let _ = done.send(());
            out
        })
    });
    let stderr_reader = child.stderr.take().map(|mut pipe| {
        let done = done_tx.clone();
        std::thread::spawn(move || {
            let mut tail: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        tail.extend_from_slice(&chunk[..read]);
                        if tail.len() > STDERR_TAIL {
                            tail.drain(..tail.len() - STDERR_TAIL);
                        }
                    }
                }
            }
            let _ = done.send(());
            tail
        })
    });
    drop(done_tx);

    let timed_out = !wait_for(&child, job.timeout);
    if timed_out {
        jail.terminate();
    }
    let status = child.wait();
    // Grandchildren still holding the pipes would keep the readers open.
    jail.terminate();
    let readers = usize::from(stdout_reader.is_some()) + usize::from(stderr_reader.is_some());
    let mut finished = 0;
    while finished < readers && done_rx.recv_timeout(Duration::from_secs(2)).is_ok() {
        finished += 1;
    }
    let stdout = if finished == readers { stdout_reader.and_then(|reader| reader.join().ok()).unwrap_or_default() } else { Vec::new() };
    let stderr = if finished == readers { stderr_reader.and_then(|reader| reader.join().ok()).unwrap_or_default() } else { Vec::new() };
    let stderr_tail = String::from_utf8_lossy(&stderr).to_string();
    let result = if overflow.load(std::sync::atomic::Ordering::SeqCst) {
        Err(Failure::TooLarge)
    } else if timed_out {
        Err(Failure::Timeout(job.timeout))
    } else {
        match status {
            Ok(status) if status.success() => Ok(stdout),
            Ok(status) => Err(Failure::Exit(status.code().unwrap_or(-1))),
            Err(error) => Err(Failure::Spawn(error.to_string())),
        }
    };
    Outcome { result, stderr_tail, elapsed: started.elapsed() }
}

/// True if the process ended within `timeout`.
fn wait_for(child: &std::process::Child, timeout: Duration) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let millis = timeout.as_millis().min(u32::MAX as u128 - 1) as u32;
    unsafe { WaitForSingleObject(child.as_raw_handle() as _, millis) == WAIT_OBJECT_0 }
}

/// A job object that kills everything in it when closed or terminated, keeps
/// crash dialogs away and caps the memory of the whole tree.
struct JobObject(windows_sys::Win32::Foundation::HANDLE);

// The handle is only used with thread-safe kernel calls.
unsafe impl Send for JobObject {}
unsafe impl Sync for JobObject {}

impl JobObject {
    fn new() -> Result<JobObject, String> {
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err("couldn't create a job object".into());
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION | JOB_OBJECT_LIMIT_JOB_MEMORY;
            limits.JobMemoryLimit = JOB_MEMORY_LIMIT;
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            Ok(JobObject(handle))
        }
    }

    fn assign(&self, child: &std::process::Child) {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(self.0, child.as_raw_handle() as _);
        }
    }

    fn terminate(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn powershell(script: &str, timeout: u64) -> Outcome {
        let dir = std::env::temp_dir();
        let program = resolve_program("powershell", &dir).unwrap();
        let job = Job {
            program,
            args: vec!["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), script.into()],
            cwd: dir,
            env: base_env(),
            timeout: Duration::from_secs(timeout),
        };
        run(&job)
    }

    #[test]
    fn output_exit_codes_and_stderr_are_reported() {
        let ok = powershell("[Console]::Out.Write('{\"a\":1}')", 30);
        assert_eq!(ok.result.unwrap(), b"{\"a\":1}");
        let failed = powershell("[Console]::Error.WriteLine('boom: no token'); exit 3", 30);
        assert_eq!(failed.result, Err(Failure::Exit(3)));
        assert!(failed.stderr_tail.contains("boom: no token"));
        assert!(Failure::Exit(3).describe(&failed.stderr_tail).ends_with("boom: no token"));
    }

    #[test]
    fn hung_commands_and_their_children_are_stopped() {
        // The child ping keeps the pipe open; the job must still end it all.
        let started = Instant::now();
        let hung = powershell("Start-Process -NoNewWindow ping -ArgumentList '-n','60','127.0.0.1'; Start-Sleep 60", 3);
        assert_eq!(hung.result, Err(Failure::Timeout(Duration::from_secs(3))));
        assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
    }

    #[test]
    fn floods_are_cut_off() {
        let flood = powershell("$s = 'x' * 65536; while ($true) { [Console]::Out.Write($s) }", 30);
        assert_eq!(flood.result, Err(Failure::TooLarge));
    }

    #[test]
    fn the_environment_is_minimal() {
        std::env::set_var("DWELL_TEST_LEAK", "should-not-pass");
        let out = powershell("[Console]::Out.Write(\"[$env:DWELL_TEST_LEAK][$env:SystemRoot]\")", 30);
        let text = String::from_utf8(out.result.unwrap()).unwrap();
        assert!(text.starts_with("[]["), "{text}");
        assert!(text.len() > 4);
    }

    #[test]
    fn programs_resolve_inside_the_folder_or_on_path() {
        let dir = std::env::temp_dir().join(format!("dwell-resolve-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin").join("tool.exe"), "").unwrap();
        assert!(resolve_program("bin/tool.exe", &dir).is_ok());
        assert!(resolve_program("../outside.exe", &dir).is_err());
        assert!(resolve_program("run.cmd", &dir).unwrap_err().contains("cmd.exe"));
        assert!(resolve_program("powershell", &dir).unwrap().ends_with("powershell.exe"));
        assert!(resolve_program("no-such-program-dwell", &dir).unwrap_err().contains("PATH"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn command_lines_quote_what_needs_it() {
        let line = command_line(Path::new("C:\\Program Files\\x.exe"), &["-File".into(), "data.ps1".into(), "a b".into()]);
        assert_eq!(line, "\"C:\\Program Files\\x.exe\" -File data.ps1 \"a b\"");
    }
}
