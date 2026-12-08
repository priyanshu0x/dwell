//! How a Dwell process dies when something goes badly wrong: quietly and at
//! once, with an exit code the supervisor understands, never through
//! Windows' fault dialogs. A "has stopped working" box or a Just-In-Time
//! debugger prompt (Visual Studio registers one) keeps the dead process
//! alive until someone clicks, so nothing would restart it.
//!
//! - Panics: `panic = "abort"` ends in a fail-fast (`0xC0000409`), which
//!   goes straight to Windows Error Reporting and the JIT debugger, past
//!   any exception filter. So the panic hook records the message and ends
//!   the process itself with `PANIC_EXIT` before the abort is reached.
//! - Hard faults (an access violation, a stack overflow, anything raised in
//!   non-Rust code): the unhandled-exception filter records the code and
//!   ends the process with that code.
//! - Error mode and WER flags ask Windows for no UI in what is left (a
//!   fail-fast raised by foreign code). The supervisor's watchdog covers
//!   even that: a daemon that stopped beating while a fault reporter runs
//!   is ended by it.

use super::crumb;

/// Exit code of a Dwell process that panicked: a customer-defined NTSTATUS,
/// so it can't be mistaken for one of Windows' own.
pub const PANIC_EXIT: u32 = 0xD3E1_0001;
/// The supervisor ended a daemon stuck in Windows' fault reporting.
pub const STUCK_EXIT: u32 = 0xD3E1_0002;

/// Call first thing in every Dwell process (daemon, supervisor, CLI); the
/// error mode is inherited by the processes it starts.
pub fn install() {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SetErrorMode, SetUnhandledExceptionFilter, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
    };
    use windows_sys::Win32::System::ErrorReporting::{WerSetFlags, WER_FAULT_REPORTING_NO_UI};
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
        WerSetFlags(WER_FAULT_REPORTING_NO_UI);
        SetUnhandledExceptionFilter(Some(on_unhandled));
    }
}

/// Runs on whatever stack is left (Rust reserves some for stack
/// overflows): a few stores and one system call.
unsafe extern "system" fn on_unhandled(info: *const windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    let code = if info.is_null() || (*info).ExceptionRecord.is_null() { 0xC000_0001 } else { (*(*info).ExceptionRecord).ExceptionCode as u32 };
    crumb::blame_this_thread();
    crumb::record_fault(code);
    terminate(code)
}

/// Ends this process now with `code`: no unwinding, no destructors, no
/// fault reporting.
pub fn terminate(code: u32) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    unsafe {
        TerminateProcess(GetCurrentProcess(), code);
    }
    // TerminateProcess on our own process doesn't return; satisfy the type.
    std::process::abort()
}

/// The fault-reporting and debugger processes that keep a crashed process
/// on screen. Present while a daemon has stopped beating means it is stuck
/// behind a dialog rather than merely suspended (sleep, Modern Standby).
pub fn fault_reporters() -> Vec<(u32, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    const NAMES: [&str; 4] = ["werfault.exe", "werfaultsecure.exe", "vsjitdebugger.exe", "dwwin.exe"];
    let mut found = Vec::new();
    #[cfg(feature = "test-hooks")]
    let stand_in = super::testhooks::reporter_name();
    #[cfg(not(feature = "test-hooks"))]
    let stand_in: Option<String> = None;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
            if NAMES.contains(&name.as_str()) || stand_in.as_deref() == Some(name.as_str()) {
                found.push((entry.th32ProcessID, entry.th32ParentProcessID));
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    found
}
