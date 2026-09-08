#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn trace_startup(step: &str) {
    let Ok(path) = std::env::var("CCA_STARTUP_TRACE") else { return; };
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| {
            use std::io::Write as _;
            writeln!(file, "{step}")
        });
}

fn main() {
    trace_startup("main");
    if let Some(code) = cca_v2_lib::try_cli() {
        trace_startup("cli-branch");
        std::process::exit(code);
    }
    trace_startup("gui-branch");
    cca_v2_lib::run();
}
