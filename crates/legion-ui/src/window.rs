use std::{thread, time::Duration};

use legion_app::Client;
use legion_common::{AdvancedAction, DriverStatus, GraphicsMode, PerformanceMode, Snapshot};
use slint::{ComponentHandle, Weak};
use tokio::sync::{mpsc, oneshot};

use crate::Dashboard;

enum Command {
    Mode(PerformanceMode),
    Conservation(bool),
    Advanced(AdvancedAction),
}

pub fn run(mock: bool) -> Result<(), Box<dyn std::error::Error>> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()?;
    let window = Dashboard::new()?;
    let client = Client::new(mock)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (commands, incoming) = mpsc::channel(1);
    let (shutdown, stop) = oneshot::channel();
    let view = window.as_weak();
    let worker = thread::Builder::new()
        .name("legion-ui-ipc".into())
        .spawn(move || {
            runtime.block_on(async {
                tokio::select! {
                    () = observe(&client, &view) => {},
                    () = apply_commands(&client, &view, incoming) => {},
                    _ = stop => {},
                }
            });
        })?;

    let mode_commands = commands.clone();
    let view = window.as_weak();
    window.on_set_mode(move |index| {
        let mode = match index {
            0 => PerformanceMode::Quiet,
            1 => PerformanceMode::Balanced,
            2 => PerformanceMode::Performance,
            _ => return,
        };
        submit(&view, &mode_commands, Command::Mode(mode));
    });
    let view = window.as_weak();
    let battery_commands = commands.clone();
    window.on_set_conservation(move |value| {
        submit(&view, &battery_commands, Command::Conservation(value))
    });
    let view = window.as_weak();
    let refresh_commands = commands.clone();
    window.on_set_refresh_rate(move |hz| {
        if let Ok(hz) = u32::try_from(hz) {
            submit(
                &view,
                &refresh_commands,
                Command::Advanced(AdvancedAction::RefreshRate { hz }),
            );
        }
    });
    let view = window.as_weak();
    window.on_set_graphics_mode(move |discrete| {
        let mode = if discrete {
            GraphicsMode::Discrete
        } else {
            GraphicsMode::Hybrid
        };
        submit(
            &view,
            &commands,
            Command::Advanced(AdvancedAction::GraphicsMode { mode }),
        );
    });

    let result = window.run();
    let _ = shutdown.send(());
    worker
        .join()
        .map_err(|_| std::io::Error::other("dashboard IPC worker stopped unexpectedly"))?;
    result?;
    Ok(())
}

fn submit(view: &Weak<Dashboard>, queue: &mpsc::Sender<Command>, command: Command) {
    if let Some(window) = view.upgrade()
        && queue.try_send(command).is_ok()
    {
        window.set_busy(true);
        window.set_command_error("".into());
    }
}

async fn observe(client: &Client, view: &Weak<Dashboard>) {
    loop {
        if let Ok((state, mut updates)) = client.subscribe().await {
            set_state(view, state);
            while let Ok(state) = updates.next().await {
                set_state(view, state);
            }
        }
        let _ = view.upgrade_in_event_loop(|window| {
            window.set_connected(false);
            window.set_controls_enabled(false);
            window.set_connection_status("正在重新连接 Agent".into());
            window.set_cpu("—".into());
            window.set_cpu_fill(0.0);
            window.set_gpu("—".into());
            window.set_gpu_fill(0.0);
            window.set_battery("—".into());
            window.set_battery_fill(0.0);
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn apply_commands(
    client: &Client,
    view: &Weak<Dashboard>,
    mut queue: mpsc::Receiver<Command>,
) {
    while let Some(command) = queue.recv().await {
        let result = match command {
            Command::Mode(mode) => client.set_performance(mode).await,
            Command::Conservation(enabled) => client.set_battery_conservation(enabled).await,
            Command::Advanced(action) => client.apply(action).await,
        };
        let error = result.err().map(|error| error.to_string());
        let _ = view.upgrade_in_event_loop(move |window| {
            window.set_busy(false);
            if let Some(error) = error {
                window.set_command_error(error.into());
            }
        });
    }
}

fn set_state(view: &Weak<Dashboard>, state: Snapshot) {
    let _ = view.upgrade_in_event_loop(move |window| {
        window.set_connected(true);
        window.set_connection_status(
            if state.mock {
                "模拟设备"
            } else {
                "Agent 已连接"
            }
            .into(),
        );
        window.set_controls_enabled(state.conflicts.as_ref().is_some_and(Vec::is_empty));
        let warning = match &state.conflicts {
            Some(names) if names.is_empty() => String::new(),
            Some(names) => format!(
                "联想控制服务正在运行，硬件写入已暂停（{}）",
                names.join("、")
            ),
            None => "无法检查联想控制服务状态，硬件写入已暂停".into(),
        };
        window.set_warning(warning.into());
        let (label, index) = match state.performance_mode {
            Some(PerformanceMode::Quiet) => ("安静", 0),
            Some(PerformanceMode::Balanced) => ("均衡", 1),
            Some(PerformanceMode::Performance) => ("性能", 2),
            None if state
                .advanced
                .custom_power
                .as_ref()
                .is_some_and(|mode| mode.active) =>
            {
                ("自定义", -1)
            }
            None if state.performance_modes.is_empty() => ("性能模式不可用", -1),
            None => ("固件模式未识别", -1),
        };
        window.set_active_mode(label.into());
        window.set_mode_index(index);
        window.set_quiet_supported(state.performance_modes.contains(&PerformanceMode::Quiet));
        window.set_balanced_supported(state.performance_modes.contains(&PerformanceMode::Balanced));
        window.set_performance_supported(
            state
                .performance_modes
                .contains(&PerformanceMode::Performance),
        );
        window.set_battery_supported(state.battery_conservation.is_some());
        window.set_battery_conservation(state.battery_conservation.unwrap_or(false));
        if let Some(display) = &state.advanced.display {
            window.set_display_status(format!("主屏刷新率  {} Hz", display.refresh_hz).into());
            let next = display
                .rates_hz
                .iter()
                .copied()
                .find(|&rate| rate > display.refresh_hz)
                .or_else(|| display.rates_hz.first().copied())
                .filter(|&rate| rate != display.refresh_hz)
                .and_then(|rate| i32::try_from(rate).ok())
                .unwrap_or(0);
            window.set_next_refresh_rate(next);
        } else {
            window.set_display_status("".into());
            window.set_next_refresh_rate(0);
        }
        window.set_graphics_status(
            match state.advanced.graphics {
                Some(GraphicsMode::Hybrid) => "混合显卡",
                Some(GraphicsMode::Discrete) => "独显直连",
                None => "",
            }
            .into(),
        );
        window.set_discrete(state.advanced.graphics == Some(GraphicsMode::Discrete));
        if let Some(machine) = &state.machine {
            window.set_model_name(machine.model.as_deref().unwrap_or("Legion Rust").into());
            window.set_drivers(
                format!(
                    "联想 WMI {}    EnergyDrv {}",
                    driver_label(machine.drivers.lenovo_wmi),
                    driver_label(machine.drivers.energy_drv)
                )
                .into(),
            );
        }
        let telemetry = state.telemetry;
        window.set_cpu(display(telemetry.cpu_percent, " %").into());
        window.set_cpu_fill(telemetry.cpu_percent.map_or(0.0, |v| f32::from(v) / 100.0));
        window.set_gpu(display(telemetry.gpu_celsius, " °C").into());
        window.set_gpu_fill(
            telemetry
                .gpu_celsius
                .map_or(0.0, |v| v.clamp(0, 100) as f32 / 100.0),
        );
        window.set_battery(display(telemetry.battery_percent, " %").into());
        window.set_battery_fill(
            telemetry
                .battery_percent
                .map_or(0.0, |v| f32::from(v) / 100.0),
        );
    });
}

fn display(value: Option<impl std::fmt::Display>, unit: &str) -> String {
    value.map_or_else(|| "—".into(), |value| format!("{value}{unit}"))
}

fn driver_label(status: DriverStatus) -> &'static str {
    match status {
        DriverStatus::Ready => "就绪",
        DriverStatus::Unavailable => "未安装或不支持",
        DriverStatus::AccessDenied => "访问受限",
        DriverStatus::Failed => "检查失败",
    }
}
