//! Login starts the tray quietly. Launching Dwell from Start opens the dashboard.
#![windows_subsystem = "windows"]

fn main() -> std::io::Result<()> {
    let app = std::env::current_exe()?.with_file_name("Dwell.exe");
    std::process::Command::new(app).arg("--daemon").spawn()?;
    Ok(())
}
