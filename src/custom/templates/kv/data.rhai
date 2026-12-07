// A few facts about this machine, as a grid. Dwell runs this in its
// sandbox. A fact a system can't tell is () and is left out.
let cells = [];

let up = system_uptime();
if up != () {
    cells.push(#{ label: "UPTIME", value: `${up / 86400}d ${(up % 86400) / 3600}h`, tone: 0 });
}
let memory = system_memory();
if memory != () {
    cells.push(#{ label: "FREE RAM", value: format_bytes(memory.available), tone: 1 });
}
let cpu = system_cpu();
if cpu.load != () {
    let percent = (cpu.load * 100.0).round().to_int();
    cells.push(#{ label: "CPU", value: `${percent}%`, tone: if percent > 80 { 2 } else { 0 } });
}
cells.push(#{ label: "CORES", value: `${cpu.cores}`, tone: 4 });
let battery = system_battery();
if battery != () && battery.present && battery.percent != () {
    cells.push(#{ label: "BATTERY", value: `${battery.percent}%`, tone: if battery.charging { 1 } else { 0 } });
}

#{ subtitle: system_os(), cells: cells }
