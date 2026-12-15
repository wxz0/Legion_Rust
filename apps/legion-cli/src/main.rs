#[cfg(windows)]
use legion_common::{AdvancedAction, Color, GraphicsMode, PowerLimit};

#[cfg(windows)]
mod diagnose;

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
        [command] if command == "diagnose" => {
            let snapshot = client.snapshot().await?;
            println!("{}", serde_json::to_string_pretty(&diagnose::report(&snapshot))?);
        }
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
        [command] if command == "custom-mode" => {
            print_state(&client.apply(AdvancedAction::ActivateCustomMode).await?)?;
        }
        [command, value] if command == "refresh-rate" => {
            print_state(&client.apply(AdvancedAction::RefreshRate { hz: value.parse()? }).await?)?;
        }
        [command, value] if command == "graphics-mode" => {
            let mode = match value.as_str() {
                "hybrid" => GraphicsMode::Hybrid,
                "discrete" => GraphicsMode::Discrete,
                _ => return Err("expected hybrid or discrete".into()),
            };
            print_state(&client.apply(AdvancedAction::GraphicsMode { mode }).await?)?;
        }
        [command, limit, value] if command == "power-limit" => {
            let limit = match limit.as_str() {
                "pl1" => PowerLimit::CpuPl1,
                "pl2" => PowerLimit::CpuPl2,
                "tgp" => PowerLimit::GpuTgp,
                _ => return Err("expected pl1, pl2 or tgp".into()),
            };
            print_state(&client.apply(AdvancedAction::PowerLimit { limit, watts: value.parse()? }).await?)?;
        }
        [command, value] if command == "keyboard-color" => {
            let value = value.strip_prefix('#').unwrap_or(value);
            if value.len() != 6 {
                return Err("expected six hexadecimal digits, for example 80c8ff".into());
            }
            let [_, red, green, blue] = u32::from_str_radix(value, 16)?.to_be_bytes();
            print_state(&client.apply(AdvancedAction::KeyboardColor { color: Color { red, green, blue } }).await?)?;
        }
        [command, value] if command == "keyboard-brightness" => {
            print_state(&client.apply(AdvancedAction::KeyboardBrightness { level: value.parse()? }).await?)?;
        }
        [command] if command == "plugins-reload" => {
            print_state(&client.reload_plugins().await?)?;
        }
        [command, id, state] if command == "plugin" => {
            let enabled = match state.as_str() {
                "enable" => true,
                "disable" => false,
                _ => return Err("expected enable or disable".into()),
            };
            print_state(&client.set_plugin_enabled(id.clone(), enabled).await?)?;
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
        _ => return Err("usage: LegionCLI [--mock] <status | diagnose | watch | set-mode MODE | battery-conservation on|off | custom-mode | power-limit pl1|pl2|tgp WATTS | refresh-rate HZ | graphics-mode hybrid|discrete | keyboard-color RRGGBB | keyboard-brightness LEVEL | plugins-reload | plugin ID enable|disable>".into()),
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
