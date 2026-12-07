// One measurement: how much memory is in use. Dwell runs this in its
// sandbox; system_memory() works the same on every system (it is () where
// Dwell can't tell). The last value, a map, is the data.
let memory = system_memory();
if memory == () {
    throw "This system doesn't report its memory.";
}
let used = memory.used.to_float() / memory.total.to_float();
let percent = (used * 100.0).round().to_int();

#{
    subtitle: `${format_bytes(memory.total)} in all`,
    label: "MEMORY IN USE",
    value: `${percent}`,
    unit: "%",
    caption: `${format_bytes(memory.available)} available`,
    progress: used,
    tone: if used > 0.9 { 3 } else if used > 0.75 { 2 } else { 1 },
}
