//! Read-only facts about the machine for widget scripts: drives, memory,
//! CPU load, battery, uptime. Deliberately nothing that identifies the user
//! or the PC (no host name, user names, home paths, processes or network
//! interfaces).
//!
//! Every function answers `None` where this system can't tell (or isn't
//! implemented yet), and scripts get `()`; a widget never fails because a
//! fact is unavailable. Windows is implemented with plain Win32 calls (no
//! crate); Linux reads /proc and /sys with the standard library (and
//! statvfs for drives), through parsers that are tested on every OS. macOS
//! is not implemented yet.

#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    /// "C:" on Windows; a mount point elsewhere (never one under the home
    /// directory; a removable drive's is its name alone, because the
    /// folder it is mounted in is named after the user).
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

    pub fn disks() -> Option<Vec<Disk>> {
        let mounts = std::fs::read_to_string("/proc/self/mounts").ok()?;
        let home = std::env::var("HOME").unwrap_or_default();
        let mut found = Vec::new();
        for mount in super::parse_mounts(&mounts, &home) {
            let Ok(path) = std::ffi::CString::new(mount.path.as_str()) else {
                continue;
            };
            let mut space: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(path.as_ptr(), &mut space) } != 0 {
                continue;
            }
            let block = space.f_frsize as u64;
            let total = space.f_blocks as u64 * block;
            if total > 0 {
                found.push(Disk { mount: mount.shown, label: mount.label, total, free: space.f_bavail as u64 * block, removable: mount.removable });
            }
        }
        Some(found)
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

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, PartialEq)]
struct Mount {
    /// Where to ask for the free space.
    path: String,
    /// What a script sees.
    shown: String,
    label: String,
    removable: bool,
}

/// The drives in /proc/self/mounts: each real block device once, at its
/// first mount point. Left out: network and virtual filesystems (a dead
/// share can block the question for minutes), read-only images (snaps,
/// ISO files), system corners nobody thinks of as a drive, and anything
/// under the home directory, whose path would name the user.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_mounts(text: &str, home: &str) -> Vec<Mount> {
    // Spaces and the like are written as octal escapes (`\040`).
    fn unescape(field: &str) -> String {
        let mut bytes = Vec::with_capacity(field.len());
        let raw = field.as_bytes();
        let mut at = 0;
        while at < raw.len() {
            let octal = raw.get(at + 1..at + 4).and_then(|digits| std::str::from_utf8(digits).ok()).and_then(|digits| u8::from_str_radix(digits, 8).ok());
            match (raw[at], octal) {
                (b'\\', Some(byte)) => {
                    bytes.push(byte);
                    at += 4;
                }
                (byte, _) => {
                    bytes.push(byte);
                    at += 1;
                }
            }
        }
        String::from_utf8_lossy(&bytes).to_string()
    }
    let under = |path: &str, folder: &str| path == folder || path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'));
    let mut devices: Vec<String> = Vec::new();
    let mut found = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let (Some(device), Some(path), Some(kind)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        let path = unescape(path);
        if !device.starts_with("/dev/") || device.starts_with("/dev/loop") || matches!(kind, "squashfs" | "iso9660" | "udf" | "erofs") {
            continue;
        }
        if ["/boot", "/snap", "/var/snap", "/var/lib", "/nix", "/efi", "/recovery"].iter().any(|system| under(&path, system)) {
            continue;
        }
        if !home.is_empty() && home != "/" && under(&path, home) {
            continue;
        }
        if devices.iter().any(|seen| seen == device) {
            continue;
        }
        devices.push(device.to_string());
        let name = path.rsplit('/').next().unwrap_or_default().to_string();
        let removable = under(&path, "/media") || under(&path, "/run/media");
        found.push(Mount { shown: if removable { name.clone() } else { path.clone() }, path, label: name, removable });
    }
    found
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
    fn linux_drives_are_real_disks_outside_the_home_folder() {
        let mounts = "/dev/nvme0n1p2 / ext4 rw,relatime 0 0\n\
            proc /proc proc rw 0 0\n\
            tmpfs /run tmpfs rw 0 0\n\
            /dev/nvme0n1p1 /boot/efi vfat rw 0 0\n\
            /dev/loop3 /snap/core/1 squashfs ro 0 0\n\
            /dev/nvme0n1p2 /var/lib/docker/btrfs btrfs rw 0 0\n\
            /dev/sda1 /home ext4 rw 0 0\n\
            /dev/sdb1 /home/someone/mnt ext4 rw 0 0\n\
            //nas/share /mnt/nas cifs rw 0 0\n\
            /dev/sdc1 /run/media/someone/USB\\040STICK vfat rw 0 0\n\
            /dev/sdd1 /data xfs rw 0 0\n";
        let found = parse_mounts(mounts, "/home/someone");
        let shown: Vec<(&str, &str, bool)> = found.iter().map(|mount| (mount.shown.as_str(), mount.label.as_str(), mount.removable)).collect();
        assert_eq!(shown, [("/", "", false), ("/home", "home", false), ("USB STICK", "USB STICK", true), ("/data", "data", false)]);
        assert_eq!(found[2].path, "/run/media/someone/USB STICK");
        assert!(!found.iter().any(|mount| mount.shown.contains("someone")));
    }

    #[test]
    fn this_machine_answers() {
        assert!(cores() >= 1);
        if cfg!(any(windows, target_os = "linux")) {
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
