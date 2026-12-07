fn main() {
    // Custom widget tiles embed runtime-compiled Slint through
    // `ComponentContainer`, which Slint 1.19 still marks experimental. Set
    // here, not in the environment, so a plain `cargo build` works; it only
    // affects this build script, never the interpreter at run time.
    std::env::set_var("SLINT_ENABLE_EXPERIMENTAL_FEATURES", "component-container");
    slint_build::compile("ui/app.slint").expect("slint compile failed");
}
