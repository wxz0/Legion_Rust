#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [] => legion_ui::run(false),
        [flag] if flag == "--mock" => legion_ui::run(true),
        [flag] if flag == "--mock-update" => legion_ui::run_update_preview(),
        [flag] if flag == "--mock-plugin-update" => legion_ui::run_plugin_update_preview(),
        [flag] if flag == "--settings" => legion_ui::run_with_settings(false, true),
        _ => Err(
            "usage: LegionUI [--mock | --mock-update | --mock-plugin-update | --settings]".into(),
        ),
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("LegionUI requires Windows.");
    std::process::exit(1);
}
