//! Read-only facts about the machine for widget scripts: drives, memory,
//! CPU load, battery, uptime. Deliberately nothing that identifies the user
//! or the PC (no host name, user names, home paths, processes or network
//! interfaces).
//!
//! Every function answers `None` where this system can't tell (or isn't
//! implemented yet), and scripts get `()`; a widget never fails because a
//! fact is unavailable. Windows is implemented with plain Win32 calls (no
//! crate); Linux reads /proc and /sys with the standard library, through
//! parsers that are tested on every OS. macOS, and Linux drives (which need
//! statvfs), are not implemented yet.

#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    /// "C:" on Windows; a mount point elsewhere (never one under the home directory).
    pub mount: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
    pub removable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Battery {
    /// False on a desktop; the other fields are then meaningless.
    pub present: bool,
    pub percent: Option<u8>,
    pub charging: bool,
    pub plugged: bool,
}

pub fn os() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "other"
    }
}

pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| cores.get())
}

/// Share of all cores busy, 0..1, over a quarter of a second.
pub fn cpu_load() -> Option<f64> {
    let first = imp::cpu_times()?;
    std::thread::sleep(std::time::Duration::from_millis(250));
    let second = imp::cpu_times()?;
    load_between(first, second)
}

/// (busy, total) tick counters; the load is the busy share of the difference.
fn load_between(first: (u64, u64), second: (u64, u64)) -> Option<f64> {
    let busy = second.0.checked_sub(first.0)?;
    let total = second.1.checked_sub(first.1)?;
    (total > 0).then(|| (busy as f64 / total as f64).clamp(0.0, 1.0))
}

pub use imp::{battery, disks, memory, uptime_seconds};

#[cfg(windows)]
mod imp {
    use super::{Battery, Disk, Memory};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW};
    use windows_sys::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetSystemTimes;

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const SEM_FAILCRITICALERRORS: u32 = 1;

    // Declared here rather than through more windows-sys features.
    #[repr(C)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
        fn SetThreadErrorMode(new_mode: u32, old_mode: *mut u32) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Fixed and removable drives with a medium. Network drives are left
    /// out: asking a disconnected share for its free space can block for
    /// a long time, and nothing could interrupt it.
    pub fn disks() -> Option<Vec<Disk>> {
        let mut buffer = [0u16; 512];
        let length = unsafe { GetLogicalDriveStringsW(buffer.len() as u32, buffer.as_mut_ptr()) } as usize;
        if length == 0 || length > buffer.len() {
            return None;
        }
        // An empty card reader would otherwise raise "There is no disk in the drive".
        let mut previous = 0u32;
        unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut previous) };
        let mut found = Vec::new();
        for root in buffer[..length].split(|unit| *unit == 0).filter(|root| !root.is_empty()) {
            let root_text = String::from_utf16_lossy(root);
            let root_wide = wide(&root_text);
            let kind = unsafe { GetDriveTypeW(root_wide.as_ptr()) };
            if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
                continue;
            }
            let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
            if unsafe { GetDiskFreeSpaceExW(root_wide.as_ptr(), &mut available, &mut total, &mut free) } == 0 || total == 0 {
                continue;
            }
            let mut label = [0u16; 261];
            let named = unsafe {
                GetVolumeInformationW(root_wide.as_ptr(), label.as_mut_ptr(), label.len() as u32, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0)
            } != 0;
            let label = if named { String::from_utf16_lossy(&label[..label.iter().position(|unit| *unit == 0).unwrap_or(0)]) } else { String::new() };
            found.push(Disk { mount: root_text.trim_end_matches('\\').to_string(), label, total, free: available, removable: kind == DRIVE_REMOVABLE });
        }
        unsafe { SetThreadErrorMode(previous, std::ptr::null_mut()) };
        Some(found)
    }

    pub fn memory() -> Option<Memory> {
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(Memory { total: status.ullTotalPhys, available: status.ullAvailPhys })
    }

    pub fn cpu_times() -> Option<(u64, u64)> {
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut idle, mut kernel, mut user) = (zero, zero, zero);
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return None;
        }
        let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        // Kernel time includes idle time.
        let total = ticks(kernel) + ticks(user);
        Some((total.saturating_sub(ticks(idle)), total))
    }

    pub fn battery() -> Option<Battery> {
        let mut status = SystemPowerStatus { ac_line_status: 0, battery_flag: 0, battery_life_percent: 0, system_status_flag: 0, battery_life_time: 0, battery_full_life_time: 0 };
        if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
            return None;
        }
        // 128: no system battery; 255: unknown status.
        let present = status.battery_flag != 128 && status.battery_flag != 255;
        Some(Battery {
            present,
            percent: (present && status.battery_life_percent <= 100).then_some(status.battery_life_percent),
            charging: present && status.battery_flag & 8 != 0,
            plugged: status.ac_line_status == 1,
        })
    }

    pub fn uptime_seconds() -> Option<u64> {
        Some(unsafe { GetTickCount64() } / 1000)
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{Battery, Disk, Memory};

    /// Not yet: free space needs statvfs, which the standard library
    /// doesn't offer. Mounts under the home directory must stay out.
    pub fn disks() -> Option<Vec<Disk>> {
        None
    }

    pub fn memory() -> Option<Memory> {
        super::parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }

    pub fn cpu_times() -> Option<(u64, u64)> {
        super::parse_proc_stat(&std::fs::read_to_string("/proc/stat").ok()?)
    }

    pub fn battery() -> Option<Battery> {
        let supplies = std::fs::read_dir("/sys/class/power_supply").ok()?;
        let mut battery = Battery { present: false, percent: None, charging: false, plugged: false };
        for supply in supplies.flatten() {
            let read = |name: &str| std::fs::read_to_string(supply.path().join(name)).map(|text| text.trim().to_string()).unwrap_or_default();
            match read("type").as_str() {
                "Mains" => battery.plugged |= read("online") == "1",
                "Battery" if !battery.present => {
                    battery.present = true;
                    battery.percent = read("capacity").parse::<u8>().ok().filter(|percent| *percent <= 100);
                    battery.charging = read("status") == "Charging";
                }
                _ => {}
            }
        }
        Some(battery)
    }

    pub fn uptime_seconds() -> Option<u64> {
        let text = std::fs::read_to_string("/proc/uptime").ok()?;
        text.split_whitespace().next()?.parse::<f64>().ok().map(|seconds| seconds as u64)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::{Battery, Disk, Memory};

    pub fn disks() -> Option<Vec<Disk>> {
        None
    }
    pub fn memory() -> Option<Memory> {
        None
    }
    pub fn cpu_times() -> Option<(u64, u64)> {
        None
    }
    pub fn battery() -> Option<Battery> {
        None
    }
    pub fn uptime_seconds() -> Option<u64> {
        None
    }
}

/// `MemTotal` and `MemAvailable` of /proc/meminfo (in kB there).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_meminfo(text: &str) -> Option<Memory> {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
            .map(|kb| kb * 1024)
    };
    Some(Memory { total: field("MemTotal")?, available: field("MemAvailable")? })
}

/// (busy, total) jiffies from the `cpu` line of /proc/stat; idle and iowait
/// count as not busy.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_stat(text: &str) -> Option<(u64, u64)> {
    let line = text.lines().find(|line| line.starts_with("cpu "))?;
    let values: Vec<u64> = line.split_whitespace().skip(1).filter_map(|value| value.parse().ok()).collect();
    if values.len() < 4 {
        return None;
    }
    // user nice system idle iowait irq softirq steal (guest time is already in user)
    let total: u64 = values.iter().take(8).sum();
    let idle = values[3] + values.get(4).copied().unwrap_or(0);
    Some((total.saturating_sub(idle), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_parsers_read_proc_files() {
        let meminfo = "MemTotal:       16314424 kB\nMemFree:         1234 kB\nMemAvailable:    8157212 kB\n";
        assert_eq!(parse_meminfo(meminfo), Some(Memory { total: 16314424 * 1024, available: 8157212 * 1024 }));
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
        let stat = "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4\n";
        assert_eq!(parse_proc_stat(stat), Some((150, 1000)));
        assert_eq!(load_between((150, 1000), (250, 1200)), Some(0.5));
        assert_eq!(load_between((150, 1000), (150, 1000)), None);
    }

    #[test]
    fn this_machine_answers() {
        assert!(cores() >= 1);
        if cfg!(windows) {
            let disks = disks().unwrap();
            assert!(disks.iter().any(|disk| disk.total > 0 && disk.free <= disk.total), "{disks:?}");
            let memory = memory().unwrap();
            assert!(memory.total > 0 && memory.available <= memory.total);
            assert!(uptime_seconds().unwrap() > 0);
            assert!(battery().is_some());
            let load = cpu_load().unwrap();
            assert!((0.0..=1.0).contains(&load));
        }
    }
}
