//! Versioned IPC request/response protocol and client capability adaptation.

use legion_common::{
    AdvancedAction, AutomationRule, HalError, PerformanceMode, PowerSetting, Snapshot,
};
use serde::{Deserialize, Serialize};

pub mod game_library;

pub fn supports_rule(
    rule: &AutomationRule,
    godmode_v2: bool,
    power_settings: bool,
    display_controls: bool,
    peripheral_locks: bool,
) -> bool {
    rule.actions.iter().all(|action| match action {
        legion_common::ControlAction::Device { command } => {
            if command.is_peripheral_lock() {
                peripheral_locks
            } else if command.is_display_extension() {
                display_controls
            } else if command.is_power_setting() {
                power_settings
            } else {
                godmode_v2 || command.is_legacy()
            }
        }
        _ => true,
    })
}

pub fn supports_rule_with_overclock(
    rule: &AutomationRule,
    godmode_v2: bool,
    power_settings: bool,
    display_controls: bool,
    peripheral_locks: bool,
    overclock_controls: bool,
) -> bool {
    rule.actions.iter().all(|action| match action {
        legion_common::ControlAction::Device {
            command:
                AdvancedAction::SetCpuOverclock { .. }
                | AdvancedAction::SetCpuOcParam { .. }
                | AdvancedAction::ApplyCpuOcDefaults
                | AdvancedAction::ResetCpuOverclock
                | AdvancedAction::SetGpuOverclock { .. }
                | AdvancedAction::SetGpuOcOffsets { .. }
                | AdvancedAction::ApplyGpuOcDefaults
                | AdvancedAction::ResetGpuOverclock,
        } => overclock_controls,
        legion_common::ControlAction::Device { command } if command.is_peripheral_lock() => {
            peripheral_locks
        }
        legion_common::ControlAction::Device { command } if command.is_display_extension() => {
            display_controls
        }
        legion_common::ControlAction::Device { command } if command.is_power_setting() => {
            power_settings
        }
        legion_common::ControlAction::Device { command } => godmode_v2 || command.is_legacy(),
        _ => true,
    })
}

pub fn adapt_state_legacy(
    mut state: Snapshot,
    godmode_v2: bool,
    power_settings: bool,
    display_controls: bool,
    peripheral_locks: bool,
) -> Snapshot {
    if !godmode_v2 && let Some(tuning) = &mut state.advanced.custom_power {
        // Older v1 clients recognize only these limit IDs and linear ranges.
        tuning
            .limits
            .retain(|limit| limit.limit.is_legacy() && limit.step_watts != 0);
        tuning.fan_table = None;
        tuning.fan_full_speed = None;
    }
    if !display_controls
        && state
            .advanced
            .graphics
            .is_some_and(legion_common::GraphicsMode::is_extended)
    {
        state.advanced.graphics = Some(legion_common::GraphicsMode::Hybrid);
    }
    if let Some(extensions) = &mut state.extensions {
        extensions.automation.retain(|rule| {
            supports_rule_with_overclock(
                rule,
                godmode_v2,
                power_settings,
                display_controls,
                peripheral_locks,
                true,
            )
        });
    }
    state
}

/// Adapts a snapshot to the capabilities advertised by a client.
pub fn adapt_state(
    mut state: Snapshot,
    godmode_v2: bool,
    power_settings: bool,
    display_controls: bool,
    peripheral_locks: bool,
    overclock_controls: bool,
) -> Snapshot {
    state = adapt_state_legacy(
        state,
        godmode_v2,
        power_settings,
        display_controls,
        peripheral_locks,
    );
    if let Some(extensions) = &mut state.extensions {
        extensions.automation.retain(|rule| {
            supports_rule_with_overclock(
                rule,
                godmode_v2,
                power_settings,
                display_controls,
                peripheral_locks,
                overclock_controls,
            )
        });
    }
    if !overclock_controls {
        state.advanced.cpu_oc = None;
        state.advanced.gpu_oc = None;
    }
    state
}

pub fn adapt_state_with_overclock(
    state: Snapshot,
    godmode_v2: bool,
    power_settings: bool,
    display_controls: bool,
    peripheral_locks: bool,
    overclock_controls: bool,
) -> Snapshot {
    adapt_state(
        state,
        godmode_v2,
        power_settings,
        display_controls,
        peripheral_locks,
        overclock_controls,
    )
}

pub const VERSION: u16 = 1;
pub const MAX_FRAME: usize = 64 * 1024;
pub const MAX_GAME_CONFIG_BYTES: usize = MAX_FRAME - 512;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Request {
    pub version: u16,
    pub id: u64,
    /// Opt in to enum variants that older v1 clients cannot deserialize.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub godmode_v2: bool,
    /// Independently opt in to battery power settings in automation action enums.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub power_settings: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub display_controls: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub peripheral_locks: bool,
    /// Opt in to CPU/GPU overclock controls and their optional state blocks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overclock_controls: bool,
    /// Opt in to Steam candidates in game scheduler discovery replies.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_steam: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lifecycle: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plugin_game_discovery: bool,
    /// Opt out of discrete-GPU process enumeration on `state.subscribe` when only metrics are needed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gpu_metrics_only: bool,
    #[serde(flatten)]
    pub call: Call,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    #[serde(rename = "gpu_oc.refresh")]
    RefreshGpuOc,
    #[serde(rename = "settings.refresh")]
    RefreshHostSettings,
    #[serde(rename = "settings.conflict_suite")]
    ManageConflictSuite {
        suite: legion_common::ConflictSuite,
        disable: bool,
    },
    #[serde(rename = "settings.lenovo_startup")]
    ManageLenovoStartup { pause: bool },
    #[serde(rename = "settings.agent_autostart")]
    SetAgentAutostart { enabled: bool },
    #[serde(rename = "state.get")]
    GetState,
    #[serde(rename = "agent.shutdown")]
    Shutdown,
    #[serde(rename = "state.subscribe")]
    Subscribe,
    #[serde(rename = "state.subscribe_passive")]
    SubscribePassive,
    #[serde(rename = "performance.set_mode")]
    SetPerformance { mode: PerformanceMode },
    #[serde(rename = "battery.set_conservation")]
    SetBatteryConservation { enabled: bool },
    #[serde(rename = "device.apply")]
    Apply(AdvancedAction),
    #[serde(rename = "plugins.reload")]
    ReloadPlugins,
    #[serde(rename = "plugins.set_enabled")]
    SetPluginEnabled { id: String, enabled: bool },
    #[serde(rename = "plugins.ui_action")]
    PluginUiAction {
        plugin_id: String,
        view_id: String,
        control_id: String,
        value: legion_common::plugin_ui::UiActionValue,
    },
    #[serde(rename = "plugins.install_local")]
    PluginInstallLocal { id: String, version: String },
    #[serde(rename = "plugins.install_batch")]
    PluginInstallBatch {
        items: Vec<legion_common::plugin_discovery::PluginVersionRef>,
    },
    #[serde(rename = "plugins.rollback")]
    PluginRollback { id: String, version: String },
    #[serde(rename = "plugins.set_installed_enabled")]
    PluginSetInstalledEnabled { id: String, enabled: bool },
    #[serde(rename = "plugins.uninstall")]
    PluginUninstall { id: String },
    #[serde(rename = "plugins.get_discovery_settings")]
    PluginGetDiscoverySettings { id: String },
    #[serde(rename = "plugins.local_status")]
    PluginLocalStatus,
    #[serde(rename = "plugins.allow_unsigned")]
    PluginAllowUnsigned { allow: bool },
    #[serde(rename = "plugins.import_unsigned")]
    PluginImportUnsigned { directory: String },
    #[serde(rename = "plugins.approve_unsigned")]
    PluginApproveUnsigned { id: String, fingerprint: String },
    #[serde(rename = "plugins.revoke_unsigned")]
    PluginRevokeUnsigned { id: String },
    #[serde(rename = "plugins.remove_unsigned")]
    PluginRemoveUnsigned { id: String },
    #[serde(rename = "plugins.replace_discovery_settings")]
    PluginReplaceDiscoverySettings {
        id: String,
        revision: u32,
        settings: Box<legion_common::plugin_discovery::Settings>,
    },
    #[serde(rename = "automation.replace")]
    ReplaceAutomation {
        revision: u32,
        rules: Vec<AutomationRule>,
    },
    #[serde(rename = "performance.apply_preset")]
    ApplyPowerPreset { limits: Vec<PowerSetting> },
    /// Create (`id: None`) or update a power profile; `limits: None` keeps stored values.
    #[serde(rename = "power_profiles.save")]
    SavePowerProfile {
        id: Option<String>,
        name: String,
        #[serde(flatten)]
        changes: legion_common::ProfileChanges,
    },
    #[serde(rename = "power_profiles.set_link_power_plans")]
    SetLinkPowerPlans { enabled: bool },
    #[serde(rename = "power_profiles.delete")]
    DeletePowerProfile { id: String },
    #[serde(rename = "power_profiles.set_active")]
    SetActivePowerProfile { id: String },
    #[serde(rename = "game_scheduler.get_config")]
    GameSchedulerGetConfig,
    #[serde(rename = "game_scheduler.replace_config")]
    GameSchedulerReplaceConfig {
        revision: u32,
        config: Box<legion_common::game_scheduler::GameSchedulerConfig>,
    },
    #[serde(rename = "game_scheduler.set_paused")]
    GameSchedulerSetPaused { paused: bool },
    #[serde(rename = "game_scheduler.discover_games")]
    GameSchedulerDiscoverGames,
    #[serde(rename = "game_scheduler.test_popup")]
    GameSchedulerTestPopup,
    #[serde(rename = "game_scheduler.clean_memory")]
    GameSchedulerCleanMemory {
        mode: legion_common::game_scheduler::MemoryCleanupMode,
    },
    #[serde(rename = "overlay.get_config")]
    OverlayGetConfig,
    #[serde(rename = "overlay.replace_config")]
    OverlayReplaceConfig {
        revision: u32,
        config: Box<legion_common::overlay::OverlayConfig>,
    },
    #[serde(rename = "overlay.set_enabled")]
    OverlaySetEnabled { enabled: bool },
    #[serde(rename = "overlay.set_drag_mode")]
    OverlaySetDragMode { unlocked: bool },
}

impl Call {
    pub fn is_control_write(&self) -> bool {
        !matches!(
            self,
            Self::GetState
                | Self::Subscribe
                | Self::SubscribePassive
                | Self::RefreshHostSettings
                | Self::RefreshGpuOc
                | Self::GameSchedulerGetConfig
                | Self::GameSchedulerDiscoverGames
                | Self::OverlayGetConfig
                | Self::PluginGetDiscoverySettings { .. }
                | Self::PluginLocalStatus
        )
    }

    pub fn is_plugin_registry(&self) -> bool {
        matches!(
            self,
            Self::PluginInstallLocal { .. }
                | Self::PluginInstallBatch { .. }
                | Self::PluginRollback { .. }
                | Self::PluginSetInstalledEnabled { .. }
                | Self::PluginUninstall { .. }
                | Self::PluginGetDiscoverySettings { .. }
                | Self::PluginReplaceDiscoverySettings { .. }
                | Self::PluginLocalStatus
                | Self::PluginAllowUnsigned { .. }
                | Self::PluginImportUnsigned { .. }
                | Self::PluginApproveUnsigned { .. }
                | Self::PluginRevokeUnsigned { .. }
                | Self::PluginRemoveUnsigned { .. }
        )
    }

    pub fn is_game_scheduler(&self) -> bool {
        matches!(
            self,
            Self::GameSchedulerGetConfig
                | Self::GameSchedulerReplaceConfig { .. }
                | Self::GameSchedulerSetPaused { .. }
                | Self::GameSchedulerDiscoverGames
                | Self::GameSchedulerTestPopup
                | Self::GameSchedulerCleanMemory { .. }
        )
    }

    pub fn is_overlay(&self) -> bool {
        matches!(
            self,
            Self::OverlayGetConfig
                | Self::OverlayReplaceConfig { .. }
                | Self::OverlaySetEnabled { .. }
                | Self::OverlaySetDragMode { .. }
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Message {
    Response(Response),
    Event(Event),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Response {
    pub version: u16,
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Result(Box<Snapshot>),
    GameSchedulerConfig(Box<legion_common::game_scheduler::GameSchedulerConfig>),
    DiscoveredGames(Vec<legion_common::game_scheduler::DiscoveredGame>),
    DiscoveryReport(Box<legion_common::plugin_discovery::ScanResult>),
    PluginDiscoverySettings(Box<legion_common::plugin_discovery::Settings>),
    PluginBatchInstall(Box<legion_common::plugin_discovery::PluginBatchInstallResult>),
    LocalPlugins(Box<legion_common::plugin_discovery::LocalPlugins>),
    OverlayConfig(Box<legion_common::overlay::OverlayConfig>),
    Error(ApiError),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Event {
    pub version: u16,
    #[serde(flatten)]
    pub update: Update,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "event", content = "data")]
pub enum Update {
    #[serde(rename = "state.changed")]
    StateChanged(Box<Snapshot>),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum ApiError {
    #[error("incompatible IPC protocol version")]
    IncompatibleVersion,
    #[error("unsupported hardware feature")]
    Unsupported,
    #[error("hardware access denied")]
    AccessDenied,
    #[error("this operation requires AC power")]
    RequiresAc,
    #[error("another Lenovo controller may be active")]
    Conflict,
    #[error("the requested value is outside the active hardware range")]
    InvalidValue,
    #[error("a higher-priority control source currently holds this resource")]
    ControlLease,
    #[error("memory cleanup requires an active detected game")]
    NoActiveGame,
    #[error("settings changed in another client")]
    AutomationChanged,
    #[error("overlay settings changed in another client")]
    OverlayChanged,
    #[error("plugin authorization changed in another client")]
    PluginSettingsChanged,
    #[error("local plugin files do not match the approved SHA-256 fingerprints")]
    PluginFingerprintMismatch,
    #[error("hardware operation failed; see agent logs")]
    Backend,
}

impl From<&HalError> for ApiError {
    fn from(error: &HalError) -> Self {
        match error {
            HalError::Unsupported => Self::Unsupported,
            HalError::AccessDenied => Self::AccessDenied,
            HalError::RequiresAc => Self::RequiresAc,
            HalError::Conflict | HalError::GpuAsleep => Self::Conflict,
            HalError::InvalidValue => Self::InvalidValue,
            HalError::ControlLease => Self::ControlLease,
            HalError::Backend(_) => Self::Backend,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legion_common::{AlwaysOnUsbMode, ControlAction, Extensions, Trigger};

    #[test]
    fn profile_saves_round_trip_with_only_the_changed_fields() {
        let call = Call::SavePowerProfile {
            id: Some("default".into()),
            name: "默认配置".into(),
            changes: legion_common::ProfileChanges {
                fan: Some(legion_common::ProfileFan::FullSpeed),
                power_plan: Some(legion_common::PowerPlan::Quiet),
                ..Default::default()
            },
        };
        let json = serde_json::to_value(&call).unwrap();
        assert_eq!(json["method"], "power_profiles.save");
        assert_eq!(json["params"]["fan"]["type"], "full_speed");
        assert_eq!(json["params"]["power_plan"], "quiet");
        assert!(json["params"].get("limits").is_none());
        let back: Call = serde_json::from_value(json).unwrap();
        let Call::SavePowerProfile { changes, .. } = back else {
            panic!("wrong call");
        };
        assert_eq!(changes.limits, None);
        assert_eq!(changes.fan, Some(legion_common::ProfileFan::FullSpeed));
    }

    #[test]
    fn old_clients_keep_the_hybrid_value_without_new_action_variants() {
        let rule = AutomationRule {
            enabled: true,
            trigger: Trigger::OnAc,
            executable: None,
            gpu_celsius_at_least: None,
            cooldown_seconds: 10,
            actions: vec![ControlAction::Device {
                command: AdvancedAction::LogoLight { enabled: true },
            }],
        };
        assert!(!supports_rule(&rule, true, true, false, false));
        assert!(supports_rule(&rule, true, true, true, false));
        let state = Snapshot {
            mock: false,
            agent_version: None,
            performance_mode: None,
            performance_modes: Vec::new(),
            battery_conservation: None,
            machine: None,
            conflicts: None,
            telemetry: Default::default(),
            advanced: legion_common::AdvancedState {
                graphics: Some(legion_common::GraphicsMode::HybridAuto),
                ..Default::default()
            },
            active_plugins: Vec::new(),
            extensions: None,
        };
        assert_eq!(
            adapt_state(state.clone(), true, true, false, false, true)
                .advanced
                .graphics,
            Some(legion_common::GraphicsMode::Hybrid)
        );
        assert_eq!(
            adapt_state(state, true, true, true, false, true)
                .advanced
                .graphics,
            Some(legion_common::GraphicsMode::HybridAuto)
        );
    }

    #[test]
    fn overclock_state_requires_an_explicit_client_opt_in() {
        let mut state = Snapshot {
            mock: true,
            advanced: Default::default(),
            ..serde_json::from_value(serde_json::json!({"mock":true})).unwrap()
        };
        state.advanced.cpu_oc = Some(Default::default());
        state.advanced.gpu_oc = Some(Default::default());
        assert!(
            adapt_state_with_overclock(state.clone(), true, true, true, true, false)
                .advanced
                .cpu_oc
                .is_none()
        );
        let adapted = adapt_state_with_overclock(state, true, true, true, true, true);
        assert!(adapted.advanced.cpu_oc.is_some());
        assert!(adapted.advanced.gpu_oc.is_some());
    }

    #[test]
    fn wp1_clients_can_keep_godmode_without_receiving_wp2_action_variants() {
        let rule = |command| AutomationRule {
            enabled: true,
            trigger: Trigger::OnAc,
            executable: None,
            gpu_celsius_at_least: None,
            cooldown_seconds: 10,
            actions: vec![ControlAction::Device { command }],
        };
        let mut state = Snapshot {
            mock: true,
            agent_version: None,
            performance_mode: None,
            performance_modes: Vec::new(),
            battery_conservation: None,
            machine: None,
            conflicts: None,
            telemetry: Default::default(),
            advanced: Default::default(),
            active_plugins: Vec::new(),
            extensions: Some(Extensions {
                automation: vec![
                    rule(AdvancedAction::FanFullSpeed { enabled: true }),
                    rule(AdvancedAction::AlwaysOnUsb {
                        mode: AlwaysOnUsbMode::OnAlways,
                    }),
                ],
                ..Default::default()
            }),
        };
        state.advanced.always_on_usb = Some(AlwaysOnUsbMode::Off);
        let wp1 = adapt_state(state.clone(), true, false, false, false, true);
        assert_eq!(wp1.advanced.always_on_usb, Some(AlwaysOnUsbMode::Off));
        assert_eq!(wp1.extensions.unwrap().automation.len(), 1);
        assert!(
            adapt_state(state.clone(), false, false, false, false, true)
                .extensions
                .unwrap()
                .automation
                .is_empty()
        );
        assert_eq!(
            adapt_state(state, true, true, false, false, true)
                .extensions
                .unwrap()
                .automation
                .len(),
            2
        );
    }
    #[test]
    fn wp3_clients_do_not_receive_peripheral_action_variants() {
        let rule = AutomationRule {
            enabled: true,
            trigger: Trigger::OnAc,
            executable: None,
            gpu_celsius_at_least: None,
            cooldown_seconds: 10,
            actions: vec![ControlAction::Device {
                command: AdvancedAction::FnLock { enabled: true },
            }],
        };
        assert!(!supports_rule(&rule, true, true, true, false));
        assert!(supports_rule(&rule, true, true, true, true));
    }
}

#[cfg(test)]
mod host_settings_compatibility {
    use super::*;
    use legion_common::{AgentAutostartBlocker, ConflictSuite, HostSettings};

    #[test]
    fn v1_agent_autostart_blocker_is_optional_and_ignored_by_old_clients() {
        let old = r#"{"agent_autostart":false}"#;
        let mut settings: HostSettings = serde_json::from_str(old).unwrap();
        assert_eq!(settings.agent_autostart_blocker, None);
        assert!(
            serde_json::to_value(&settings)
                .unwrap()
                .get("agent_autostart_blocker")
                .is_none()
        );
        settings.agent_autostart_blocker = Some(AgentAutostartBlocker::NotInstalled);
        let wire = serde_json::to_string(&settings).unwrap();
        #[derive(Deserialize)]
        struct LegacyHostSettings {
            agent_autostart: Option<bool>,
        }
        assert_eq!(
            serde_json::from_str::<LegacyHostSettings>(&wire)
                .unwrap()
                .agent_autostart,
            Some(false)
        );
        assert_eq!(
            serde_json::from_str::<HostSettings>(&wire).unwrap(),
            settings
        );
    }

    #[test]
    fn v1_host_settings_are_optional_and_new_commands_round_trip() {
        let old = r#"{"automation_revision":2,"automation":[],"plugins":null,"plugin_log":[]}"#;
        let mut extensions: legion_common::Extensions = serde_json::from_str(old).unwrap();
        assert!(extensions.host_settings.is_none());
        assert!(
            !serde_json::to_value(&extensions)
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("host_settings")
        );
        extensions.host_settings = Some(HostSettings {
            agent_autostart: Some(false),
            ..Default::default()
        });
        #[derive(Deserialize)]
        struct LegacyExtensions {
            automation_revision: u32,
            automation: Vec<legion_common::AutomationRule>,
        }
        let legacy: LegacyExtensions =
            serde_json::from_value(serde_json::to_value(&extensions).unwrap()).unwrap();
        assert_eq!(legacy.automation_revision, 2);
        assert!(legacy.automation.is_empty());
        let call = Call::ManageConflictSuite {
            suite: ConflictSuite::Vantage,
            disable: true,
        };
        let wire = serde_json::to_string(&call).unwrap();
        assert!(wire.contains("settings.conflict_suite"));
        assert!(matches!(
            serde_json::from_str(&wire).unwrap(),
            Call::ManageConflictSuite {
                suite: ConflictSuite::Vantage,
                disable: true
            }
        ));
        assert_eq!(VERSION, 1);
    }
}

#[cfg(test)]
mod game_scheduler_compatibility {
    use super::*;
    use legion_common::{
        Extensions,
        game_scheduler::{DiscoveredGame, GameSchedulerStatus, GameSource, MemoryCleanupMode},
    };

    #[test]
    fn scheduler_methods_and_typed_replies_round_trip_in_v1() {
        let calls = [
            ("game_scheduler.get_config", Call::GameSchedulerGetConfig),
            (
                "game_scheduler.replace_config",
                Call::GameSchedulerReplaceConfig {
                    revision: 7,
                    config: Box::default(),
                },
            ),
            (
                "game_scheduler.set_paused",
                Call::GameSchedulerSetPaused { paused: true },
            ),
            (
                "game_scheduler.discover_games",
                Call::GameSchedulerDiscoverGames,
            ),
            ("game_scheduler.test_popup", Call::GameSchedulerTestPopup),
            (
                "game_scheduler.clean_memory",
                Call::GameSchedulerCleanMemory {
                    mode: MemoryCleanupMode::WorkingSetAndStandby,
                },
            ),
        ];
        assert_eq!(VERSION, 1);
        for (method, call) in calls {
            let wire = serde_json::to_value(Request {
                version: VERSION,
                id: 42,
                godmode_v2: true,
                power_settings: true,
                display_controls: true,
                peripheral_locks: true,
                overclock_controls: true,
                include_steam: false,
                lifecycle: false,
                plugin_game_discovery: false,
                gpu_metrics_only: false,
                call,
            })
            .unwrap();
            assert_eq!(wire["method"], method);
            let decoded: Request = serde_json::from_value(wire.clone()).unwrap();
            assert!(decoded.call.is_game_scheduler());
            assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
        }
        for outcome in [
            Outcome::GameSchedulerConfig(Box::default()),
            Outcome::DiscoveredGames(vec![DiscoveredGame {
                display_name: "Demo".into(),
                executable: "demo.exe".into(),
                full_path: None,
                source: GameSource::Profile,
            }]),
        ] {
            let wire = serde_json::to_value(Message::Response(Response {
                version: VERSION,
                id: 42,
                outcome,
            }))
            .unwrap();
            assert_eq!(wire["version"], 1);
            assert_eq!(
                serde_json::to_value(serde_json::from_value::<Message>(wire.clone()).unwrap())
                    .unwrap(),
                wire
            );
        }
    }

    #[test]
    fn steam_discovery_is_opted_into_by_new_clients() {
        let old = serde_json::json!({ "version": 1, "id": 42, "method": "game_scheduler.discover_games" });
        let decoded: Request = serde_json::from_value(old.clone()).unwrap();
        assert!(matches!(decoded.call, Call::GameSchedulerDiscoverGames));
        assert!(!decoded.include_steam);

        #[derive(Deserialize)]
        struct LegacyRequest {
            #[serde(flatten)]
            call: LegacyCall,
        }
        #[derive(Deserialize)]
        #[serde(tag = "method", content = "params")]
        enum LegacyCall {
            #[serde(rename = "game_scheduler.discover_games")]
            Discover,
        }
        let new = serde_json::to_value(Request {
            include_steam: true,
            ..decoded
        })
        .unwrap();
        let previous: LegacyRequest = serde_json::from_value(new.clone()).unwrap();
        assert!(matches!(previous.call, LegacyCall::Discover));
        assert!(
            serde_json::from_value::<Request>(new)
                .unwrap()
                .include_steam
        );
    }

    #[test]
    fn old_clients_ignore_scheduler_extension_in_the_existing_result() {
        #[derive(Deserialize)]
        struct LegacyResponse {
            version: u16,
            result: LegacySnapshot,
        }
        #[derive(Deserialize)]
        struct LegacySnapshot {
            mock: bool,
            extensions: LegacyExtensions,
        }
        #[derive(Deserialize)]
        struct LegacyExtensions {
            automation_revision: u32,
        }
        let snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "mock": true, "performance_mode": "balanced", "battery_conservation": null,
            "extensions": Extensions { automation_revision: 3, game_scheduler: Some(GameSchedulerStatus {
                enabled: true, paused: true, ..Default::default()
            }), ..Default::default() },
        })).unwrap();
        let snapshot = adapt_state(snapshot, false, false, false, false, false);
        let wire = serde_json::to_value(Response {
            version: VERSION,
            id: 5,
            outcome: Outcome::Result(Box::new(snapshot)),
        })
        .unwrap();
        assert_eq!(
            wire["result"]["extensions"]["game_scheduler"]["paused"],
            true
        );
        let old: LegacyResponse = serde_json::from_value(wire).unwrap();
        assert_eq!(old.version, 1);
        assert!(old.result.mock);
        assert_eq!(old.result.extensions.automation_revision, 3);
    }
}
#[test]
fn overlay_fields_are_optional_in_legacy_snapshots() {
    let snapshot: Snapshot = serde_json::from_str(
            r#"{"mock":true,"telemetry":{"gpu_mhz":1500},"extensions":{"automation":[],"plugins":null,"plugin_log":[]}}"#,
        ).unwrap();
    assert_eq!(snapshot.telemetry.gpu_mhz, Some(1500));
    assert_eq!(snapshot.telemetry.gpu_power_mw, None);
    assert_eq!(snapshot.telemetry.gpu_vram_percent, None);
    assert_eq!(snapshot.extensions.as_ref().unwrap().overlay, None);
    let json = serde_json::to_value(snapshot).unwrap();
    assert!(json["telemetry"].get("gpu_power_mw").is_none());
    assert!(json["extensions"].get("overlay").is_none());
}

#[test]
fn overlay_methods_round_trip_in_v1_and_old_extensions_ignore_overlay() {
    use legion_common::{
        Extensions,
        overlay::{OverlayConfig, OverlayStatus},
    };
    for (method, call) in [
        ("overlay.get_config", Call::OverlayGetConfig),
        (
            "overlay.replace_config",
            Call::OverlayReplaceConfig {
                revision: 3,
                config: Box::default(),
            },
        ),
        (
            "overlay.set_enabled",
            Call::OverlaySetEnabled { enabled: true },
        ),
        (
            "overlay.set_drag_mode",
            Call::OverlaySetDragMode { unlocked: true },
        ),
    ] {
        let request = Request {
            version: VERSION,
            id: 1,
            godmode_v2: false,
            power_settings: false,
            display_controls: false,
            peripheral_locks: false,
            overclock_controls: false,
            include_steam: false,
            lifecycle: false,
            plugin_game_discovery: false,
            gpu_metrics_only: false,
            call,
        };
        let json = serde_json::to_value(request).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["method"], method);
        assert!(
            serde_json::from_value::<Request>(json)
                .unwrap()
                .call
                .is_overlay()
        );
    }

    let result = Outcome::OverlayConfig(Box::default());
    let json = serde_json::to_value(result).unwrap();
    let Outcome::OverlayConfig(config) = serde_json::from_value(json).unwrap() else {
        panic!("missing typed overlay response");
    };
    assert_eq!(*config, OverlayConfig::default());

    #[derive(Deserialize)]
    struct OldExtensions {
        automation_revision: u32,
    }
    let extensions = Extensions {
        automation_revision: 9,
        overlay: Some(OverlayStatus {
            enabled: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let old: OldExtensions =
        serde_json::from_value(serde_json::to_value(extensions).unwrap()).unwrap();
    assert_eq!(old.automation_revision, 9);
}

#[test]
fn plugin_ui_action_and_snapshot_extensions_round_trip_in_v1() {
    use legion_common::{
        Extensions,
        plugin_ui::{UiActionValue, UiBadgeTone, UiContribution, UiControl, UiSlot},
    };

    let request = Request {
        version: VERSION,
        id: 11,
        godmode_v2: true,
        power_settings: true,
        display_controls: true,
        peripheral_locks: true,
        overclock_controls: true,
        include_steam: false,
        lifecycle: true,
        plugin_game_discovery: false,
        gpu_metrics_only: false,
        call: Call::PluginUiAction {
            plugin_id: "quick-controls".into(),
            view_id: "main".into(),
            control_id: "eco".into(),
            value: UiActionValue::Bool(true),
        },
    };
    assert!(request.call.is_control_write());
    let wire = serde_json::to_value(&request).unwrap();
    assert_eq!(wire["method"], "plugins.ui_action");
    let decoded: Request = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), wire);

    let extensions = Extensions {
        automation_revision: 4,
        plugin_ui: vec![UiContribution {
            plugin_id: "quick-controls".into(),
            id: "main".into(),
            slot: UiSlot::Sidebar,
            title: "快捷控制".into(),
            summary: None,
            icon: Some("sliders".into()),
            controls: vec![UiControl::Badge {
                id: "status".into(),
                label: "已启用".into(),
                tone: UiBadgeTone::Positive,
            }],
        }],
        ..Default::default()
    };
    #[derive(Deserialize)]
    struct LegacyExtensions {
        automation_revision: u32,
    }
    let json = serde_json::to_value(&extensions).unwrap();
    let legacy: LegacyExtensions = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(legacy.automation_revision, 4);
    let roundtrip: Extensions = serde_json::from_value(json).unwrap();
    assert_eq!(roundtrip.plugin_ui, extensions.plugin_ui);
}

#[test]
fn plugin_batch_and_rollback_round_trip_in_v1() {
    use legion_common::plugin_discovery::{PluginBatchInstallItem, PluginBatchInstallResult};
    use serde_json::json;

    for (method, params) in [
        (
            "plugins.install_batch",
            json!({"items": [
                {"id": "scanner", "version": "2.0.0"},
                {"id": "quick-controls", "version": "3.0.0", "approve_scope": true}
            ]}),
        ),
        (
            "plugins.rollback",
            json!({"id": "scanner", "version": "1.0.0"}),
        ),
    ] {
        let json = json!({"version": 1, "id": 14, "method": method, "params": params});
        let request: Request = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(request.version, VERSION);
        assert!(request.call.is_plugin_registry());
        assert!(request.call.is_control_write());
        assert_eq!(serde_json::to_value(request).unwrap(), json);
    }

    let result = PluginBatchInstallResult {
        items: vec![
            PluginBatchInstallItem {
                id: "scanner".into(),
                version: "2.0.0".into(),
                ok: true,
                requires_reapproval: true,
                error: None,
            },
            PluginBatchInstallItem {
                id: "quick-controls".into(),
                version: "3.0.0".into(),
                ok: false,
                requires_reapproval: false,
                error: Some("package not found".into()),
            },
        ],
        local: Default::default(),
    };
    let json = serde_json::to_value(Response {
        version: VERSION,
        id: 14,
        outcome: Outcome::PluginBatchInstall(Box::new(result.clone())),
    })
    .unwrap();
    let items = &json["plugin_batch_install"]["items"];
    assert_eq!(items[0]["requires_reapproval"], true);
    assert!(items[0].get("error").is_none());
    assert!(items[1].get("requires_reapproval").is_none());
    let decoded: Response = serde_json::from_value(json).unwrap();
    let Outcome::PluginBatchInstall(decoded_result) = decoded.outcome else {
        panic!("expected a batch install response");
    };
    assert_eq!(*decoded_result, result);
}

#[test]
fn legacy_plugin_records_omit_the_optional_previous_version() {
    use legion_common::plugin_discovery::{InstalledPlugin, Settings};
    use serde_json::json;

    let installed: InstalledPlugin = serde_json::from_value(json!({
        "id": "scanner", "version": "1.0.0", "enabled": false,
    }))
    .unwrap();
    let settings: Settings = serde_json::from_value(json!({"version": "1.0.0"})).unwrap();
    assert_eq!(installed.previous_version, None);
    assert_eq!(settings.previous_version, None);
    assert!(
        serde_json::to_value(installed)
            .unwrap()
            .get("previous_version")
            .is_none()
    );
    assert!(
        serde_json::to_value(settings)
            .unwrap()
            .get("previous_version")
            .is_none()
    );
}
