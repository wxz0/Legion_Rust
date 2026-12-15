#[cfg(windows)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [] => legion_ui::run(false).await,
        [flag] if flag == "--mock" => legion_ui::run(true).await,
        _ => Err("usage: LegionUI [--mock]".into()),
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("LegionUI requires Windows.");
    std::process::exit(1);
}
