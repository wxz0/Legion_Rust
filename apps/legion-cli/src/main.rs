#[cfg(windows)]
mod installer;

#[cfg(windows)]
use legion_common::{
    AdvancedAction, AlwaysOnUsbMode, Color, ConflictSuite, GraphicsMode, InstantBootMode,
    PowerLimit, Snapshot,
    game_scheduler::{GameSchedulerStatus, MemoryCleanupMode},
    overlay::{OverlayDisplayMode, OverlayLayout, OverlayStatus},
};

#[cfg(windows)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let (mock, args) = match args.split_first() {
        Some((flag, rest)) if flag == "--mock" => (true, rest),
        _ => (false, args.as_slice()),
    };
    if let [command, rest @ ..] = args
        && command == "installer"
    {
        if mock {
            return Err("the installer helper requires the desktop session".into());
        }
        let status = installer::run(rest).await?;
        if status != 0 {
            std::process::exit(status);
        }
        return Ok(());
    }
    if let [command, dir, flags @ ..] = args
        && command == "plugin-validate"
    {
        let dir = std::path::absolute(dir)?;
        let info = legion_plugin::discovery::Script::validate_directory(&dir)?;
        match flags {
            [] => println!("Plugin manifest, Lua source and sandbox checks passed."),
            [flag] if flag == "--json" => print_state(&info)?,
            _ => return Err("usage: plugin-validate <directory> [--json]".into()),
        }
        return Ok(());
    }
    let client = legion_app::Client::new(mock)?;
    match args {
        [command] if command == "shutdown" => client.shutdown().await?,
        [command] if command == "status" => print_state(&client.snapshot().await?)?,
        [command, rest @ ..] if command == "overlay" => print_state(&overlay(&client, rest).await?)?,
        [command] if command == "game-status" => print_state(game_status(&client.snapshot().await?)?)?,
        [command, action] if command == "game-scheduler" => {
            let snapshot = match action.as_str() {
                "on" | "off" => {
                    // Read the revision first so a concurrent edit cannot be silently overwritten.
                    let revision = game_status(&client.snapshot().await?)?.config_revision;
                    let mut config = client.game_scheduler_config().await?;
                    config.enabled = action == "on";
                    client.replace_game_scheduler_config(revision, config).await?
                }
                "pause" | "resume" => client.pause_game_scheduler(action == "pause").await?,
                _ => return Err("expected on, off, pause or resume".into()),
            };
            print_state(game_status(&snapshot)?)?;
        }
        [command] if command == "game-discover" => print_state(&client.discover_games().await?)?,
        [command] if command == "game-discover-report" => print_state(&client.discovery_report().await?)?,
        [command, id, version] if command == "plugin-install-local" => {
            print_state(&client.plugin_install_local(id.clone(), version.clone()).await?)?;
        }
        [command, id] if command == "plugin-discovery-settings" => {
            print_state(&client.plugin_discovery_settings(id.clone()).await?)?;
        }
        [command, id, path] if command == "plugin-discovery-replace" => {
            use std::io::Read;
            let mut content = Vec::new();
            std::fs::File::open(path)?.take(32 * 1024 + 1).read_to_end(&mut content)?;
            if content.len() > 32 * 1024 {
                return Err("plugin discovery settings exceed 32 KiB".into());
            }
            let settings: legion_common::plugin_discovery::Settings = serde_json::from_slice(&content)?;
            print_state(&client.replace_plugin_discovery_settings(id.clone(), settings.revision, settings).await?)?;
        }
        [command] if command == "game-popup-test" => print_state(game_status(&client.test_game_popup().await?)?)?,
        [command, rest @ ..] if command == "memory-clean" => {
            let mode = match rest {
                [] => MemoryCleanupMode::WorkingSetOnly,
                [flag] if flag == "--standby" => MemoryCleanupMode::WorkingSetAndStandby,
                _ => return Err("usage: LegionCLI [--mock] memory-clean [--standby]".into()),
            };
            print_state(game_status(&client.clean_game_memory(mode).await?)?)?;
        }
        [command] if command == "host-settings" => {
            print_host(&client.refresh_host_settings().await?)?;
        }
        [command, value] if command == "lenovo-startup" => {
            let pause = match value.as_str() {
                "pause" => true,
                "resume" => false,
                _ => return Err("expected pause or resume".into()),
            };
            print_host(&client.manage_lenovo_startup(pause).await?)?;
        }
        [command, value] if command == "agent-autostart" => {
            let enabled = match value.as_str() {
                "on" => true,
                "off" => false,
                _ => return Err("expected on or off".into()),
            };
            print_host(&client.set_agent_autostart(enabled).await?)?;
        }
        [command, suite, action] if command == "conflict-suite" => {
            let suite = match suite.as_str() {
                "vantage" => ConflictSuite::Vantage,
                "zone" => ConflictSuite::LegionZone,
                "space" => ConflictSuite::LegionSpace,
                _ => return Err("expected vantage, zone or space".into()),
            };
            let stop = match action.as_str() {
                "stop" | "pause" => true,
                _ => return Err("expected stop".into()),
            };
            print_host(&client.manage_conflict_suite(suite, stop).await?)?;
        }
        [command, path] if command == "automation-replace" => {
            use std::io::Read;
            let mut bytes = Vec::new();
            std::fs::File::open(path)?.take(65_537).read_to_end(&mut bytes)?;
            if bytes.len() > 65_536 {
                return Err("automation JSON exceeds 64 KiB".into());
            }
            let rules = serde_json::from_slice(&bytes)?;
            let revision = client.snapshot().await?.extensions.ok_or("automation unavailable")?.automation_revision;
            print_state(&client.replace_automation(revision, rules).await?.extensions)?;
        }
        [command] if command == "diagnose" => {
            let snapshot = client.snapshot().await?;
            println!("{}", serde_json::to_string_pretty(&legion_app::diagnose::report(&snapshot))?);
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
        [command, value] if command == "always-on-usb" => {
            let mode = match value.as_str() {
                "off" => AlwaysOnUsbMode::Off,
                "sleep" => AlwaysOnUsbMode::OnWhenSleeping,
                "always" => AlwaysOnUsbMode::OnAlways,
                _ => return Err("expected off, sleep or always".into()),
            };
            print_state(&client.apply(AdvancedAction::AlwaysOnUsb { mode }).await?)?;
        }
        [command, value] if command == "instant-boot" => {
            let mode = match value.as_str() {
                "off" => InstantBootMode::Off,
                "ac" => InstantBootMode::AcAdapter,
                "usb-pd" => InstantBootMode::UsbPowerDelivery,
                "both" => InstantBootMode::AcAdapterAndUsbPowerDelivery,
                _ => return Err("expected off, ac, usb-pd or both".into()),
            };
            print_state(&client.apply(AdvancedAction::InstantBoot { mode }).await?)?;
        }
        [command, value] if matches!(command.as_str(), "night-charge" | "flip-to-start" | "logo-light") => {
            let enabled = match value.as_str() {
                "on" => true,
                "off" => false,
                _ => return Err("expected on or off".into()),
            };
            let action = if command == "night-charge" {
                AdvancedAction::BatteryNightCharge { enabled }
            } else if command == "flip-to-start" {
                AdvancedAction::FlipToStart { enabled }
            } else {
                AdvancedAction::LogoLight { enabled }
            };
            print_state(&client.apply(action).await?)?;
        }
        [command, value] if matches!(command.as_str(), "fn-lock" | "win-lock" | "touchpad-lock") => {
            let enabled = match value.as_str() {
                "on" => true,
                "off" => false,
                _ => return Err("expected on or off".into()),
            };
            let action = match command.as_str() {
                "fn-lock" => AdvancedAction::FnLock { enabled },
                "win-lock" => AdvancedAction::WinKeyLock { enabled },
                _ => AdvancedAction::TouchpadLock { enabled },
            };
            print_state(&client.apply(action).await?)?;
        }
        [command] if command == "custom-mode" => {
            print_state(&client.apply(AdvancedAction::ActivateCustomMode).await?)?;
        }
        [command, value] if command == "refresh-rate" => {
            print_state(&client.apply(AdvancedAction::RefreshRate { hz: value.parse()? }).await?)?;
        }
        [command, value] if command == "screen-brightness" => {
            print_state(&client.apply(AdvancedAction::ScreenBrightness { percent: value.parse()? }).await?)?;
        }
        [command, value] if matches!(command.as_str(), "hdr" | "overdrive") => {
            let enabled = match value.as_str() { "on" => true, "off" => false, _ => return Err("expected on or off".into()) };
            let action = if command == "hdr" { AdvancedAction::Hdr { enabled } } else { AdvancedAction::Overdrive { enabled } };
            print_state(&client.apply(action).await?)?;
        }
        [command] if command == "gpu-restart" => {
            print_state(&client.apply(AdvancedAction::RestartDiscreteGpu).await?)?;
        }
        [command, value] if command == "graphics-mode" => {
            let mode = match value.as_str() {
                "hybrid" => GraphicsMode::Hybrid,
                "discrete" => GraphicsMode::Discrete,
                "hybrid-igpu" => GraphicsMode::HybridIGpuOnly,
                "hybrid-auto" => GraphicsMode::HybridAuto,
                _ => return Err("expected hybrid, hybrid-igpu, hybrid-auto or discrete".into()),
            };
            print_state(&client.apply(AdvancedAction::GraphicsMode { mode }).await?)?;
        }
        [command, state] if command == "fan-full-speed" => {
            let enabled = match state.as_str() { "on" => true, "off" => false, _ => return Err("expected on|off".into()) };
            print_state(&client.apply(AdvancedAction::FanFullSpeed { enabled }).await?)?;
        }
        [command, levels] if command == "fan-table" => {
            let action = if levels == "reset" { AdvancedAction::ResetFanTable } else {
                let levels = levels.split(',').map(str::parse).collect::<Result<Vec<u16>, _>>()?.try_into()
                    .map_err(|_| "expected 10 comma-separated fan levels")?;
                legion_common::validate_fan_table(&levels)?;
                AdvancedAction::FanTable { levels }
            };
            print_state(&client.apply(action).await?)?;
        }
        [command, limit, value] if command == "power-limit" => {
            let limit = match limit.as_str() {
                "pl1" => PowerLimit::CpuPl1,
                "pl2" => PowerLimit::CpuPl2,
                "tgp" => PowerLimit::GpuTgp,
                "peak" => PowerLimit::CpuPeak,
                "cross" => PowerLimit::CpuCrossLoad,
                "cpu-temp" => PowerLimit::CpuTempLimit,
                "gpu-boost" => PowerLimit::GpuBoost,
                "gpu-temp" => PowerLimit::GpuTempLimit,
                "gpu-tpp" => PowerLimit::GpuTppOffset,
                "gpu-to-cpu" => PowerLimit::GpuToCpuBoost,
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
        _ => return Err("usage: LegionCLI [--mock] <status | shutdown | overlay status|show|hide|mode always|game|layout horizontal|vertical | game-status | game-scheduler on|off|pause|resume | game-discover | game-popup-test | memory-clean [--standby] | diagnose | host-settings | lenovo-startup pause|resume | agent-autostart on|off | conflict-suite vantage|zone|space pause|resume | automation-replace JSON_FILE | watch | set-mode MODE | battery-conservation on|off | always-on-usb off|sleep|always | instant-boot off|ac|usb-pd|both | night-charge on|off | flip-to-start on|off | logo-light on|off | fn-lock on|off | win-lock on|off | touchpad-lock on|off | custom-mode | power-limit pl1|pl2|peak|cross|cpu-temp|tgp|gpu-boost|gpu-temp|gpu-tpp|gpu-to-cpu VALUE | fan-full-speed on|off | fan-table RESET_OR_10_LEVELS | refresh-rate HZ | screen-brightness PERCENT | hdr on|off | overdrive on|off | graphics-mode hybrid|hybrid-igpu|hybrid-auto|discrete | gpu-restart | keyboard-color RRGGBB | keyboard-brightness LEVEL | plugins-reload | plugin ID enable|disable>".into()),
    }
    Ok(())
}

#[cfg(windows)]
async fn overlay(
    client: &legion_app::Client,
    args: &[String],
) -> Result<OverlayStatus, Box<dyn std::error::Error>> {
    fn status(snapshot: &Snapshot) -> Result<OverlayStatus, Box<dyn std::error::Error>> {
        snapshot
            .extensions
            .as_ref()
            .and_then(|ext| ext.overlay)
            .ok_or_else(|| "overlay unavailable; update Agent".into())
    }
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let snapshot = match args.as_slice() {
        ["status"] => client.snapshot().await?,
        ["show" | "hide"] => {
            status(&client.snapshot().await?)?;
            client.set_overlay_enabled(args[0] == "show").await?
        }
        ["mode", "always" | "game"] | ["layout", "horizontal" | "vertical"] => {
            let revision = status(&client.snapshot().await?)?.config_revision;
            let mut config = client.overlay_config().await?;
            match args.as_slice() {
                ["mode", "always"] => config.display_mode = OverlayDisplayMode::Always,
                ["mode", "game"] => config.display_mode = OverlayDisplayMode::OnlyInGame,
                ["layout", "horizontal"] => config.layout = OverlayLayout::Horizontal,
                ["layout", "vertical"] => config.layout = OverlayLayout::Vertical,
                _ => unreachable!(),
            }
            client.replace_overlay_config(revision, config).await?
        }
        _ => return Err("usage: LegionCLI [--mock] overlay <status | show | hide | mode always|game | layout horizontal|vertical>".into()),
    };
    status(&snapshot)
}

#[cfg(windows)]
fn game_status(snapshot: &Snapshot) -> Result<&GameSchedulerStatus, Box<dyn std::error::Error>> {
    snapshot
        .extensions
        .as_ref()
        .and_then(|ext| ext.game_scheduler.as_ref())
        .ok_or_else(|| "game scheduler unavailable".into())
}

#[cfg(windows)]
fn print_host(snapshot: &Snapshot) -> Result<(), Box<dyn std::error::Error>> {
    let settings = snapshot
        .extensions
        .as_ref()
        .and_then(|extension| extension.host_settings.as_ref())
        .ok_or("host settings unavailable")?;
    Ok(print_state(settings)?)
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
