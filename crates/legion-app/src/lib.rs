//! Client-side IPC wrapper, configuration helpers, and sanitized diagnostic report generation.

#![cfg(windows)]

pub mod config;
pub mod diagnose;

use std::sync::atomic::{AtomicU64, Ordering};

use legion_common::game_scheduler::{DiscoveredGame, GameSchedulerConfig, MemoryCleanupMode};
use legion_common::overlay::OverlayConfig;
use legion_common::plugin_discovery::{
    Candidate, LocalPlugins, PluginBatchInstallResult, PluginVersionRef, ScanResult, Settings,
    is_auxiliary_executable,
};
use legion_common::{AdvancedAction, AutomationRule, PerformanceMode, PowerSetting, Snapshot};
pub use legion_ipc::IpcError;
use legion_ipc::{Endpoint, Subscription};
pub use legion_protocol::{ApiError, MAX_GAME_CONFIG_BYTES, game_library};
use legion_protocol::{Call, Outcome};

pub struct Client {
    endpoint: Endpoint,
    sequence: AtomicU64,
    guard_controls: bool,
}

pub enum LocalPluginAction {
    Status,
    Allow(bool),
    Import(String),
    Approve { id: String, fingerprint: String },
    Revoke(String),
    Remove(String),
}

impl Client {
    pub fn new(mock: bool) -> Result<Self, IpcError> {
        Ok(Self {
            endpoint: Endpoint::current(mock)?,
            sequence: AtomicU64::new(1),
            guard_controls: false,
        })
    }

    pub fn for_desktop(mock: bool) -> Result<Self, IpcError> {
        Ok(Self {
            guard_controls: true,
            ..Self::new(mock)?
        })
    }

    pub async fn shutdown(&self) -> Result<(), IpcError> {
        self.request(Call::Shutdown).await.map(|_| ())
    }

    pub async fn shutdown_process(mut self, pid: u32) -> Result<(), IpcError> {
        self.endpoint.expect_server_pid(pid);
        self.shutdown().await
    }

    pub async fn snapshot(&self) -> Result<Snapshot, IpcError> {
        self.request(Call::GetState).await
    }

    pub async fn refresh_host_settings(&self) -> Result<Snapshot, IpcError> {
        self.request(Call::RefreshHostSettings).await
    }
    pub async fn refresh_gpu_oc(&self) -> Result<Snapshot, IpcError> {
        self.request(Call::RefreshGpuOc).await
    }
    pub async fn manage_conflict_suite(
        &self,
        suite: legion_common::ConflictSuite,
        disable: bool,
    ) -> Result<Snapshot, IpcError> {
        self.request(Call::ManageConflictSuite { suite, disable })
            .await
    }
    pub async fn manage_lenovo_startup(&self, pause: bool) -> Result<Snapshot, IpcError> {
        self.request(Call::ManageLenovoStartup { pause }).await
    }
    pub async fn set_agent_autostart(&self, enabled: bool) -> Result<Snapshot, IpcError> {
        self.request(Call::SetAgentAutostart { enabled }).await
    }

    pub async fn set_performance(&self, mode: PerformanceMode) -> Result<Snapshot, IpcError> {
        self.request(Call::SetPerformance { mode }).await
    }

    pub async fn set_battery_conservation(&self, enabled: bool) -> Result<Snapshot, IpcError> {
        self.request(Call::SetBatteryConservation { enabled }).await
    }

    pub async fn apply(&self, action: AdvancedAction) -> Result<Snapshot, IpcError> {
        self.request(Call::Apply(action)).await
    }

    pub async fn reload_plugins(&self) -> Result<Snapshot, IpcError> {
        self.request(Call::ReloadPlugins).await
    }

    pub async fn replace_automation(
        &self,
        revision: u32,
        rules: Vec<AutomationRule>,
    ) -> Result<Snapshot, IpcError> {
        self.request(Call::ReplaceAutomation { revision, rules })
            .await
    }

    pub async fn apply_power_preset(
        &self,
        limits: Vec<PowerSetting>,
    ) -> Result<Snapshot, IpcError> {
        self.request(Call::ApplyPowerPreset { limits }).await
    }

    pub async fn save_power_profile(
        &self,
        id: Option<String>,
        name: String,
        changes: legion_common::ProfileChanges,
    ) -> Result<Snapshot, IpcError> {
        self.request(Call::SavePowerProfile { id, name, changes })
            .await
    }

    pub async fn set_link_power_plans(&self, enabled: bool) -> Result<Snapshot, IpcError> {
        self.request(Call::SetLinkPowerPlans { enabled }).await
    }

    pub async fn delete_power_profile(&self, id: String) -> Result<Snapshot, IpcError> {
        self.request(Call::DeletePowerProfile { id }).await
    }

    pub async fn set_active_power_profile(&self, id: String) -> Result<Snapshot, IpcError> {
        self.request(Call::SetActivePowerProfile { id }).await
    }

    pub async fn set_plugin_enabled(
        &self,
        id: String,
        enabled: bool,
    ) -> Result<Snapshot, IpcError> {
        self.request(Call::SetPluginEnabled { id, enabled }).await
    }

    pub async fn plugin_ui_action(
        &self,
        plugin_id: String,
        view_id: String,
        control_id: String,
        value: legion_common::plugin_ui::UiActionValue,
    ) -> Result<Snapshot, IpcError> {
        self.request(Call::PluginUiAction {
            plugin_id,
            view_id,
            control_id,
            value,
        })
        .await
    }

    // Calling again after a disconnect always retrieves a fresh snapshot first.
    pub async fn subscribe(&self) -> Result<(Snapshot, Subscription), IpcError> {
        legion_ipc::subscribe(&self.endpoint, self.next_id()).await
    }

    pub async fn subscribe_with_gpu(
        &self,
        poll_gpu: bool,
    ) -> Result<(Snapshot, Subscription), IpcError> {
        legion_ipc::subscribe_with_gpu(&self.endpoint, self.next_id(), poll_gpu).await
    }

    pub async fn subscribe_with_options(
        &self,
        poll_gpu: bool,
        gpu_processes: bool,
    ) -> Result<(Snapshot, Subscription), IpcError> {
        legion_ipc::subscribe_with_options(&self.endpoint, self.next_id(), poll_gpu, gpu_processes)
            .await
    }

    pub async fn game_scheduler_config(&self) -> Result<GameSchedulerConfig, IpcError> {
        match legion_ipc::request_outcome(
            &self.endpoint,
            self.next_id(),
            Call::GameSchedulerGetConfig,
        )
        .await?
        {
            Outcome::GameSchedulerConfig(config) => Ok(*config),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn replace_game_scheduler_config(
        &self,
        revision: u32,
        config: GameSchedulerConfig,
    ) -> Result<Snapshot, IpcError> {
        self.request(Call::GameSchedulerReplaceConfig {
            revision,
            config: Box::new(config),
        })
        .await
    }

    pub async fn pause_game_scheduler(&self, paused: bool) -> Result<Snapshot, IpcError> {
        self.request(Call::GameSchedulerSetPaused { paused }).await
    }

    pub async fn discover_games(&self) -> Result<Vec<DiscoveredGame>, IpcError> {
        match legion_ipc::request_outcome(
            &self.endpoint,
            self.next_id(),
            Call::GameSchedulerDiscoverGames,
        )
        .await?
        {
            Outcome::DiscoveredGames(games) => Ok(games),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn discovery_report(&self) -> Result<ScanResult, IpcError> {
        let mut report = match legion_ipc::discovery_report(&self.endpoint, self.next_id()).await? {
            Outcome::DiscoveryReport(report) => *report,
            Outcome::DiscoveredGames(games) => ScanResult {
                candidates: games
                    .into_iter()
                    .map(|game| Candidate {
                        game,
                        plugin_id: None,
                        platform_id: None,
                        additional_sources: Vec::new(),
                    })
                    .collect(),
                ..ScanResult::default()
            },
            _ => return Err(IpcError::UnexpectedResponse),
        };
        // Older Agents may return auxiliary programs in either response format.
        report
            .candidates
            .retain(|candidate| !is_auxiliary_executable(&candidate.game.executable));
        Ok(report)
    }

    pub async fn plugin_install_local(
        &self,
        id: String,
        version: String,
    ) -> Result<Settings, IpcError> {
        self.plugin_request(Call::PluginInstallLocal { id, version })
            .await
    }

    pub async fn plugin_uninstall(&self, id: String) -> Result<Settings, IpcError> {
        self.plugin_request(Call::PluginUninstall { id }).await
    }

    pub async fn plugin_install_batch(
        &self,
        items: Vec<PluginVersionRef>,
    ) -> Result<PluginBatchInstallResult, IpcError> {
        let call = Call::PluginInstallBatch { items };
        self.check_control(&call).await?;
        match legion_ipc::request_outcome(&self.endpoint, self.next_id(), call).await? {
            Outcome::PluginBatchInstall(result) => Ok(*result),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn plugin_rollback(
        &self,
        id: String,
        version: String,
    ) -> Result<LocalPlugins, IpcError> {
        let call = Call::PluginRollback { id, version };
        self.check_control(&call).await?;
        match legion_ipc::request_outcome(&self.endpoint, self.next_id(), call).await? {
            Outcome::LocalPlugins(status) => Ok(*status),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn set_installed_plugin_enabled(
        &self,
        id: String,
        enabled: bool,
    ) -> Result<LocalPlugins, IpcError> {
        let call = Call::PluginSetInstalledEnabled { id, enabled };
        self.check_control(&call).await?;
        match legion_ipc::request_outcome(&self.endpoint, self.next_id(), call).await? {
            Outcome::LocalPlugins(status) => Ok(*status),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn plugin_discovery_settings(&self, id: String) -> Result<Settings, IpcError> {
        self.plugin_request(Call::PluginGetDiscoverySettings { id })
            .await
    }

    pub async fn replace_plugin_discovery_settings(
        &self,
        id: String,
        revision: u32,
        settings: Settings,
    ) -> Result<Settings, IpcError> {
        self.plugin_request(Call::PluginReplaceDiscoverySettings {
            id,
            revision,
            settings: Box::new(settings),
        })
        .await
    }

    async fn plugin_request(&self, call: Call) -> Result<Settings, IpcError> {
        self.check_control(&call).await?;
        match legion_ipc::request_outcome(&self.endpoint, self.next_id(), call).await? {
            Outcome::PluginDiscoverySettings(settings) => Ok(*settings),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn local_plugins(&self, action: LocalPluginAction) -> Result<LocalPlugins, IpcError> {
        let call = match action {
            LocalPluginAction::Status => Call::PluginLocalStatus,
            LocalPluginAction::Allow(allow) => Call::PluginAllowUnsigned { allow },
            LocalPluginAction::Import(directory) => Call::PluginImportUnsigned { directory },
            LocalPluginAction::Approve { id, fingerprint } => {
                Call::PluginApproveUnsigned { id, fingerprint }
            }
            LocalPluginAction::Revoke(id) => Call::PluginRevokeUnsigned { id },
            LocalPluginAction::Remove(id) => Call::PluginRemoveUnsigned { id },
        };
        self.check_control(&call).await?;
        match legion_ipc::request_outcome(&self.endpoint, self.next_id(), call).await? {
            Outcome::LocalPlugins(status) => Ok(*status),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn test_game_popup(&self) -> Result<Snapshot, IpcError> {
        self.request(Call::GameSchedulerTestPopup).await
    }

    pub async fn clean_game_memory(&self, mode: MemoryCleanupMode) -> Result<Snapshot, IpcError> {
        self.request(Call::GameSchedulerCleanMemory { mode }).await
    }

    pub async fn overlay_config(&self) -> Result<OverlayConfig, IpcError> {
        match legion_ipc::request_outcome(&self.endpoint, self.next_id(), Call::OverlayGetConfig)
            .await?
        {
            Outcome::OverlayConfig(config) => Ok(*config),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn replace_overlay_config(
        &self,
        revision: u32,
        config: OverlayConfig,
    ) -> Result<Snapshot, IpcError> {
        self.request(Call::OverlayReplaceConfig {
            revision,
            config: Box::new(config),
        })
        .await
    }

    pub async fn set_overlay_enabled(&self, enabled: bool) -> Result<Snapshot, IpcError> {
        self.request(Call::OverlaySetEnabled { enabled }).await
    }

    pub async fn set_overlay_drag_mode(&self, unlocked: bool) -> Result<Snapshot, IpcError> {
        self.request(Call::OverlaySetDragMode { unlocked }).await
    }

    async fn request(&self, call: Call) -> Result<Snapshot, IpcError> {
        self.check_control(&call).await?;
        legion_ipc::request(&self.endpoint, self.next_id(), call).await
    }

    async fn check_control(&self, call: &Call) -> Result<(), IpcError> {
        if self.guard_controls && call.is_control_write() {
            let state = legion_ipc::request(&self.endpoint, self.next_id(), Call::GetState).await?;
            if control_version_mismatch(&state) {
                return Err(IpcError::Api(ApiError::IncompatibleVersion));
            }
        }
        Ok(())
    }

    fn next_id(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::Relaxed)
    }
}

pub fn control_version_mismatch(state: &Snapshot) -> bool {
    state.agent_version.as_deref() != Some(env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_writes_require_the_same_agent_version() {
        let mut state: Snapshot = serde_json::from_str(r#"{"mock": true}"#).unwrap();
        assert!(control_version_mismatch(&state));
        state.agent_version = Some("0.0.1".into());
        assert!(control_version_mismatch(&state));
        state.agent_version = Some(env!("CARGO_PKG_VERSION").into());
        assert!(!control_version_mismatch(&state));
    }
}
