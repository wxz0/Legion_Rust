use legion_common::{
    ConflictSuite, ConflictSuiteStatus, HalError, HostSettings, LenovoStartupItem,
};
use legion_hal::backends::{autostart, conflicts, lenovo_startup};
use std::path::PathBuf;

pub struct Host {
    exe: PathBuf,
    mock: bool,
    tray: bool,
    simulated: HostSettings,
}

impl Host {
    pub fn new(exe: PathBuf, mock: bool, tray: bool) -> Self {
        Self {
            exe,
            mock,
            tray,
            simulated: HostSettings {
                lenovo_startup: Some(vec![
                    LenovoStartupItem {
                        label: "模拟 · Lenovo 启动应用".into(),
                        enabled: true,
                        paused_by_us: false,
                    },
                    LenovoStartupItem {
                        label: "模拟 · Lenovo 登录任务".into(),
                        enabled: true,
                        paused_by_us: false,
                    },
                    LenovoStartupItem {
                        label: "模拟 · LZService（Windows 服务）".into(),
                        enabled: true,
                        paused_by_us: false,
                    },
                    LenovoStartupItem {
                        label: "模拟 · 已停用的联想自启项".into(),
                        enabled: false,
                        paused_by_us: false,
                    },
                ]),
                conflict_suites: ConflictSuite::ALL
                    .into_iter()
                    .map(|suite| ConflictSuiteStatus {
                        suite,
                        display_name: suite.display_name().into(),
                        running_services: if suite == ConflictSuite::Vantage {
                            vec!["ImControllerService".into()]
                        } else {
                            Vec::new()
                        },
                        running_processes: if suite == ConflictSuite::Vantage {
                            vec!["lenovovantage.exe".into()]
                        } else {
                            Vec::new()
                        },
                        installed: suite == ConflictSuite::Vantage,
                        active: suite == ConflictSuite::Vantage,
                        paused_services: Vec::new(),
                    })
                    .collect(),
                agent_autostart: Some(false),
                agent_autostart_blocker: None,
                tray_available: tray,
            },
        }
    }

    pub async fn snapshot(&self) -> HostSettings {
        if self.mock {
            return self.simulated.clone();
        }
        let exe = self.exe.clone();
        let tray_available = self.tray;
        tokio::task::spawn_blocking(move || HostSettings {
            lenovo_startup: lenovo_startup::status()
                .inspect_err(|error| tracing::debug!(%error, "Lenovo startup status unavailable"))
                .ok(),
            conflict_suites: conflicts::status()
                .inspect_err(|error| tracing::debug!(%error, "service status unavailable"))
                .unwrap_or_default(),
            agent_autostart: autostart::status(&exe)
                .inspect_err(|error| tracing::debug!(%error, "startup task status unavailable"))
                .ok(),
            agent_autostart_blocker: autostart::enable_blocker(&exe),
            tray_available,
        })
        .await
        .unwrap_or_default()
    }

    pub async fn manage(&mut self, suite: ConflictSuite, disable: bool) -> Result<(), HalError> {
        if suite == ConflictSuite::FnKeys || !disable {
            return Err(HalError::Unsupported);
        }
        if self.mock {
            if let Some(state) = self
                .simulated
                .conflict_suites
                .iter_mut()
                .find(|info| info.suite == suite && info.installed)
            {
                state.running_services.clear();
                state.running_processes.clear();
                state.paused_services.clear();
                state.active = false;
                return Ok(());
            }
            return Err(HalError::Unsupported);
        }
        tokio::task::spawn_blocking(move || conflicts::manage(suite, true))
            .await
            .map_err(join_error)?
    }

    pub async fn manage_lenovo_startup(&mut self, pause: bool) -> Result<(), HalError> {
        if self.mock {
            for item in self.simulated.lenovo_startup.iter_mut().flatten() {
                if pause && item.enabled {
                    item.enabled = false;
                    item.paused_by_us = true;
                } else if !pause && item.paused_by_us {
                    item.enabled = true;
                    item.paused_by_us = false;
                }
            }
            return Ok(());
        }
        tokio::task::spawn_blocking(move || lenovo_startup::manage(pause))
            .await
            .map_err(join_error)?
    }

    pub async fn set_autostart(&mut self, enabled: bool) -> Result<(), HalError> {
        if self.mock {
            self.simulated.agent_autostart = Some(enabled);
            return Ok(());
        }
        let exe = self.exe.clone();
        let readback = tokio::task::spawn_blocking(move || autostart::set(&exe, enabled))
            .await
            .map_err(join_error)??;
        if readback != enabled {
            Err(HalError::Backend(
                "startup task readback did not match".into(),
            ))
        } else {
            Ok(())
        }
    }
}

fn join_error(error: tokio::task::JoinError) -> HalError {
    HalError::Backend(error.to_string())
}
