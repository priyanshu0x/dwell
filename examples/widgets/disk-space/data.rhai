// Free space per drive. system_disks() lists the fixed and removable
// drives with their size and free space in bytes; it is () on a system
// Dwell can't read drives on yet.
let disks = system_disks();
if disks == () {
    throw "Dwell can't read the drives on this system yet.";
}

let drives = [];
let free_total = 0;
for disk in sorted_by(disks, "mount") {
    let used = disk.used.to_float() / disk.total.to_float();
    free_total += disk.free;
    let label = disk.label;
    if label == "" {
        label = if disk.removable { "Removable" } else { "Local disk" };
    }
    drives.push(#{
        letter: disk.mount,
        label: label,
        free: `${format_bytes(disk.free)} free`,
        total: `of ${format_bytes(disk.total)}`,
        used: used,
        // 1 fine, 2 under 15 % free, 3 under 5 % free
        tone: if used >= 0.95 { 3 } else if used >= 0.85 { 2 } else { 1 },
    });
}

let plural = if drives.len() == 1 { "" } else { "s" };
#{
    subtitle: `${drives.len()} drive${plural} · ${format_bytes(free_total)} free`,
    drives: drives,
}
