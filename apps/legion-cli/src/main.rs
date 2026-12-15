#[cfg(windows)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let (mock, args) = match args.split_first() {
        Some((flag, rest)) if flag == "--mock" => (true, rest),
        _ => (false, args.as_slice()),
    };
    let client = legion_app::Client::new(mock)?;
    match args {
        [command] if command == "status" => print_state(&client.snapshot().await?)?,
        [command, mode] if command == "set-mode" => {
            print_state(&client.set_performance(mode.parse()?).await?)?;
        }
        [command, state] if command == "battery-conservation" => {
            let enabled = match state.as_str() {
                "on" => true,
                "off" => false,
                _ => return Err("expected on or off".into()),
            };
            print_state(&client.set_battery_conservation(enabled).await?)?;
        }
        [command] if command == "watch" => loop {
            let (snapshot, mut subscription) = client.subscribe().await?;
            print_state(&snapshot)?;
            loop {
                match subscription.next().await {
                    Ok(snapshot) => print_state(&snapshot)?,
                    Err(error) => {
                        eprintln!("{error}");
                        break;
                    }
                }
            }
        },
        _ => return Err("usage: LegionCLI [--mock] <status | set-mode MODE | battery-conservation on|off | watch>".into()),
    }
    Ok(())
}

#[cfg(windows)]
fn print_state(value: &impl serde::Serialize) -> Result<(), serde_json::Error> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("LegionCLI requires Windows.");
    std::process::exit(1);
}
