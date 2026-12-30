fn git(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn main() {
    // Source archives and release builds without Git still report the
    // package version. A linked worktree has its own HEAD.
    if std::path::Path::new(".git").exists() {
        if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
            println!("cargo:rerun-if-changed={head}");
        }
        if let Some(branch) = git(&["symbolic-ref", "--quiet", "HEAD"]) {
            println!(
                "cargo:rustc-env=DWELL_BRANCH={}",
                branch.trim_start_matches("refs/heads/")
            );
            if let Some(reference) = git(&["rev-parse", "--git-path", &branch]) {
                if std::path::Path::new(&reference).exists() {
                    println!("cargo:rerun-if-changed={reference}");
                }
            }
        }
        if let Some(commit) = git(&["rev-parse", "--short", "HEAD"]) {
            println!("cargo:rustc-env=DWELL_COMMIT={commit}");
        }
    }
    // Custom widget tiles embed runtime-compiled Slint through
    // `ComponentContainer`, which Slint 1.19 still marks experimental. Set
    // here, not in the environment, so a plain `cargo build` works; it only
    // affects this build script, never the interpreter at run time.
    std::env::set_var("SLINT_ENABLE_EXPERIMENTAL_FEATURES", "component-container");
    slint_build::compile("ui/app.slint").expect("slint compile failed");
}
