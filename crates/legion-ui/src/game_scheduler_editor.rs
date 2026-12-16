//! The Slint form projects the protocol model; edits mutate only the addressed field.
use std::{cell::RefCell, rc::Rc};

use legion_app::{ApiError, Client, IpcError};
use legion_common::{
    CustomPower, DEFAULT_FAN_TABLE, MAX_FAN_LEVEL, MIN_FAN_TABLE, PowerLimit, PowerSetting,
    Snapshot,
    game_scheduler::{
        CustomThermalProfile, DiscoveredGame, GameFanStrategy, GameMatchTarget, GameProfile,
        GameSchedulerConfig, GameSchedulerStatus, GameSource, GameTargetMode, MemoryCleanupMode,
        TriStateAction,
    },
    plugin_discovery::ScanResult,
};
use slint::{ComponentHandle, Model, SharedString, VecModel};

use crate::{
    AppWindow, Device, GameAction, GameFanPoint, GameOption, GamePolicyFields, GamePowerRow,
    GameProfileFields, GameText,
    bindings::{ViewState, model},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Versioned {
    revision: u32,
    config: GameSchedulerConfig,
}

pub(crate) enum Request {
    Read,
    Apply {
        base: Box<Versioned>,
        draft: GameSchedulerConfig,
    },
    Discover,
    Resume,
    Preview,
}

pub(crate) enum Response {
    Read(Versioned, Box<Snapshot>),
    Applied(Versioned, Box<Snapshot>),
    Discover(ScanResult),
    Updated(Box<Snapshot>, &'static str),
}

pub(crate) fn status(snapshot: &Snapshot) -> Option<&GameSchedulerStatus> {
    snapshot.extensions.as_ref()?.game_scheduler.as_ref()
}

async fn revision(client: &Client) -> Result<u32, IpcError> {
    status(&client.snapshot().await?)
        .map(|current| current.config_revision)
        .ok_or(IpcError::Api(ApiError::Unsupported))
}

async fn read(client: &Client) -> Result<(Versioned, Box<Snapshot>), IpcError> {
    // IPC v1 returns the revision in the status, not in the configuration.
    // Never pair a stale config with a newer revision from a racing writer.
    for _ in 0..2 {
        let before = revision(client).await?;
        let config = client.game_scheduler_config().await?;
        let snapshot = client.snapshot().await?;
        if status(&snapshot).map(|live| live.config_revision) == Some(before) {
            return Ok((
                Versioned {
                    revision: before,
                    config,
                },
                Box::new(snapshot),
            ));
        }
    }
    Err(IpcError::Api(ApiError::AutomationChanged))
}

pub(crate) async fn run(client: &Client, request: Request) -> Result<Response, IpcError> {
    Ok(match request {
        Request::Read => {
            let (value, snapshot) = read(client).await?;
            Response::Read(value, snapshot)
        }
        Request::Apply { base, draft } => {
            // Revisions are scoped to one Agent instance. Also compare the saved content
            // so a restart that resets the counter cannot silently replace a different config.
            if read(client).await?.0 != *base {
                return Err(IpcError::Api(ApiError::AutomationChanged));
            }
            let snapshot = client
                .replace_game_scheduler_config(base.revision, draft.clone())
                .await?;
            let revision = status(&snapshot)
                .ok_or(IpcError::UnexpectedResponse)?
                .config_revision;
            Response::Applied(
                Versioned {
                    revision,
                    config: draft,
                },
                Box::new(snapshot),
            )
        }
        Request::Discover => Response::Discover(client.discovery_report().await?),
        Request::Resume => Response::Updated(
            Box::new(client.pause_game_scheduler(false).await?),
            "已恢复游戏自动调度。",
        ),
        Request::Preview => Response::Updated(
            Box::new(client.test_game_popup().await?),
            "已发送弹窗预览。",
        ),
    })
}

#[derive(Default)]
pub(crate) struct Editor {
    base: Option<Versioned>,
    draft: GameSchedulerConfig,
    excluded_text: String,
    selected: Option<usize>,
    discoveries: Vec<DiscoveredGame>,
    attempted: Option<u32>,
    stale: bool,
    visible: bool,
    profile_labels: Rc<VecModel<SharedString>>,
    power: Rc<VecModel<GamePowerRow>>,
    fan_points: Rc<VecModel<GameFanPoint>>,
}

impl Editor {
    fn dirty(&self) -> bool {
        self.base
            .as_ref()
            .is_some_and(|base| base.config != self.draft)
    }

    fn accept(&mut self, value: Versioned) {
        let id = self.profile().map(|profile| profile.id.clone());
        self.draft = value.config.clone();
        self.excluded_text = self.draft.excluded_executables.join(", ");
        self.selected = id
            .and_then(|id| self.draft.profiles.iter().position(|p| p.id == id))
            .or_else(|| (!self.draft.profiles.is_empty()).then_some(0));
        self.attempted = Some(value.revision);
        self.base = Some(value);
        self.stale = false;
    }

    pub(crate) fn disconnect(&mut self) {
        self.visible = false;
        self.attempted = None;
    }

    pub(crate) fn needs_read(
        &mut self,
        visible: bool,
        snapshot: Option<&Snapshot>,
        device: &Device,
    ) -> bool {
        let entered = visible && !self.visible;
        self.visible = visible;
        let Some(live) = snapshot
            .and_then(status)
            .filter(|_| visible && device.get_connected())
        else {
            return false;
        };
        let revision = live.config_revision;
        if self
            .base
            .as_ref()
            .is_some_and(|base| base.revision != revision)
        {
            self.stale = true;
            device.set_game_stale(true);
        }
        if device.get_game_busy() || self.dirty() {
            return false;
        }
        let needs_retry = entered && (self.base.is_none() || self.stale);
        if needs_retry || self.attempted != Some(revision) {
            self.attempted = Some(revision);
            return true;
        }
        false
    }

    pub(crate) fn finish(
        &mut self,
        device: &Device,
        custom: Option<&CustomPower>,
        result: Result<Response, IpcError>,
    ) -> Option<Box<Snapshot>> {
        device.set_game_busy(false);
        let mut snapshot = None;
        match result {
            Ok(Response::Read(value, latest)) => {
                self.accept(value);
                snapshot = Some(latest);
                message(device, "", false);
            }
            Ok(Response::Applied(value, latest)) => {
                self.accept(value);
                message(device, "配置已应用。", false);
                snapshot = Some(latest);
            }
            Ok(Response::Discover(report)) => {
                crate::release_controls::show_scan(device, &report);
                device.set_game_discoveries(model(report.candidates.iter().map(|candidate| {
                    let game = &candidate.game;
                    let label =
                        crate::bindings::format_game_label(&game.display_name, &game.executable);
                    let names = std::iter::once(game.source)
                        .chain(candidate.additional_sources.iter().copied())
                        .map(game_source_name)
                        .collect::<Vec<_>>()
                        .join(" / ");
                    format!("{label} · {names}").into()
                })));
                self.discoveries = report
                    .candidates
                    .into_iter()
                    .map(|candidate| candidate.game)
                    .collect();
                device.set_game_discovered(true);
                message(device, "", false);
            }
            Ok(Response::Updated(latest, notice)) => {
                snapshot = Some(latest);
                message(device, notice, false);
            }
            Err(IpcError::Api(ApiError::AutomationChanged)) => {
                self.stale = true;
                message(device, "配置已在其他窗口更改，当前修改已保留。", true);
            }
            Err(error) => message(device, &crate::window::command_error(error), true),
        }
        self.render(device, custom);
        snapshot
    }

    pub(crate) fn render(&self, device: &Device, custom: Option<&CustomPower>) {
        device.set_game_loaded(self.base.is_some());
        device.set_game_dirty(self.dirty());
        device.set_game_stale(self.stale);
        device.set_game_can_copy(custom.and_then(copy_custom).is_some());
        let c = &self.draft;
        let defaults = &c.default_profile;
        device.set_game_policy(GamePolicyFields {
            enabled: c.enabled,
            target: mode_index(&defaults.target_mode),
            popup: c.popup.enabled,
            popup_seconds: c.popup.duration_seconds as i32,
            memory_mode: memory_index(defaults.memory_cleanup),
            memory_percent: i32::from(defaults.memory_cleanup_min_percent),
            fn_lock: lock_index(defaults.fn_lock),
            touchpad_lock: lock_index(defaults.touchpad_lock),
            win_lock: lock_index(defaults.win_key_lock),
            delay: c.restore_delay_seconds as i32,
            battery_safe: c.block_performance_on_battery,
            pause_manual: c.pause_on_manual_mode_change,
            game_store: c.detection.use_game_config_store,
            gpu_detection: c.detection.use_discrete_gpu_processes,
            excluded: self.excluded_text.as_str().into(),
        });
        device.set_game_index(self.selected.map_or(-1, |index| index as i32));
        update_rows(
            &self.profile_labels,
            c.profiles
                .iter()
                .map(|profile| {
                    if profile.name.trim().is_empty() {
                        "（未命名）".into()
                    } else {
                        profile.name.as_str().into()
                    }
                })
                .collect(),
        );
        device.set_game_default_fan(
            thermal(&defaults.target_mode).map_or(0, |p| fan_index(&p.fan_strategy)),
        );
        let profile = self.profile();
        device.set_game_profile(profile.map_or_else(GameProfileFields::default, |profile| {
            let (path_match, executable) = target_value(&profile.match_target);
            let o = &profile.overrides;
            GameProfileFields {
                enabled: profile.enabled,
                name: profile.name.as_str().into(),
                target: o
                    .target_mode
                    .as_ref()
                    .map_or(0, |mode| 1 + mode_index(mode)),
                path_match,
                executable: executable.into(),
                memory_mode: o.memory_cleanup.map_or(0, |mode| 1 + memory_index(mode)),
                fn_lock: o.fn_lock.map_or(0, |lock| 1 + lock_index(lock)),
                touchpad_lock: o.touchpad_lock.map_or(0, |lock| 1 + lock_index(lock)),
                win_lock: o.win_key_lock.map_or(0, |lock| 1 + lock_index(lock)),
            }
        }));
        let spec = profile.and_then(|p| thermal(p.overrides.target_mode.as_ref()?));
        let fan = spec.map(|p| &p.fan_strategy);
        device.set_game_fan(fan.map_or(0, fan_index));
        update_rows(
            &self.fan_points,
            match fan {
                Some(GameFanStrategy::Table { levels }) => levels
                    .iter()
                    .zip(MIN_FAN_TABLE)
                    .map(|(&value, low)| GameFanPoint {
                        value: value.into(),
                        low: low.into(),
                    })
                    .collect(),
                _ => Vec::new(),
            },
        );
        // VecModel rows are retained while the user types or steps a value.
        // Compare scalar fields manually because the nested choice model has pointer equality.
        let rows = spec.map_or_else(Vec::new, |spec| power_rows(spec, custom));
        if rows.len() != self.power.row_count() {
            self.power.set_vec(rows);
        } else {
            for (index, row) in rows.into_iter().enumerate() {
                if self.power.row_data(index).is_none_or(|mut old| {
                    if old.choices.iter().ne(row.choices.iter()) {
                        return true;
                    }
                    old.choices = row.choices.clone();
                    old != row
                }) {
                    self.power.set_row_data(index, row);
                }
            }
        }
    }

    fn profile(&self) -> Option<&GameProfile> {
        self.draft.profiles.get(self.selected?)
    }

    fn profile_mut(&mut self) -> Option<&mut GameProfile> {
        self.draft.profiles.get_mut(self.selected?)
    }

    fn create(&mut self, candidate: Option<DiscoveredGame>) -> Result<(), &'static str> {
        let profiles = &mut self.draft.profiles;
        if profiles.len() >= 64 {
            return Err("最多可保存 64 个游戏档案。");
        }
        let id = (1..=64)
            .map(|i| format!("game-{i}"))
            .find(|id| !profiles.iter().any(|p| p.id.eq_ignore_ascii_case(id)))
            .expect("fewer than 64 profiles");
        let (name, match_target) = if let Some(candidate) = candidate {
            let target = candidate.full_path.as_ref().map_or_else(
                || GameMatchTarget::Executable(candidate.executable.clone()),
                |path| GameMatchTarget::FullPath(path.clone()),
            );
            if let Some(index) = profiles.iter().position(|p| {
                let (full, value) = target_value(&target);
                target_value(&p.match_target).0 == full
                    && p.match_target
                        .matches(if full { "" } else { value }, full.then_some(value))
            }) {
                self.selected = Some(index);
                return Err("此游戏已在档案中。");
            }
            (candidate.display_name, target)
        } else {
            ("新游戏".into(), GameMatchTarget::Executable(String::new()))
        };
        self.selected = Some(profiles.len());
        profiles.push(GameProfile {
            id,
            name,
            enabled: true,
            match_target,
            overrides: Default::default(),
        });
        Ok(())
    }

    fn remove(&mut self) {
        if let Some(i) = self
            .selected
            .take()
            .filter(|&i| i < self.draft.profiles.len())
        {
            self.draft.profiles.remove(i);
            self.selected = self
                .draft
                .profiles
                .len()
                .checked_sub(1)
                .map(|last| i.min(last));
        }
    }

    fn set_text(&mut self, key: GameText, value: &str) {
        match key {
            GameText::Excluded => {
                self.excluded_text = value.into();
                self.draft.excluded_executables = value
                    .split([',', '，', ';', '；'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            GameText::Name => {
                if let Some(profile) = self.profile_mut() {
                    profile.name = value.into();
                }
            }
            GameText::Executable => {
                if let Some(profile) = self.profile_mut() {
                    profile.match_target =
                        match_target(target_value(&profile.match_target).0, value.into());
                }
            }
        }
    }

    fn set_option(&mut self, key: GameOption, value: i32) {
        use GameOption::*;
        let checked = value != 0;
        let c = &mut self.draft;
        let d = &mut c.default_profile;
        match key {
            Enabled => c.enabled = checked,
            Target => set_mode(&mut d.target_mode, value),
            Popup => c.popup.enabled = checked,
            PopupSeconds => c.popup.duration_seconds = value.clamp(2, 15) as u32,
            Memory => {
                d.memory_cleanup = if checked {
                    MemoryCleanupMode::WorkingSetOnly
                } else {
                    MemoryCleanupMode::Disabled
                }
            }
            Standby => {
                d.memory_cleanup = if checked {
                    MemoryCleanupMode::WorkingSetAndStandby
                } else {
                    MemoryCleanupMode::WorkingSetOnly
                }
            }
            MemoryPercent => d.memory_cleanup_min_percent = value.clamp(0, 100) as u8,
            FnLock => d.fn_lock = lock_value(value),
            TouchpadLock => d.touchpad_lock = lock_value(value),
            WinLock => d.win_key_lock = lock_value(value),
            Delay => c.restore_delay_seconds = value.clamp(0, 120) as u32,
            BatterySafe => c.block_performance_on_battery = checked,
            PauseManual => c.pause_on_manual_mode_change = checked,
            GameStore => c.detection.use_game_config_store = checked,
            GpuDetection => c.detection.use_discrete_gpu_processes = checked,
            _ => {
                if let Some(p) = self.profile_mut() {
                    let o = &mut p.overrides;
                    match key {
                        ProfileEnabled => p.enabled = checked,
                        ProfileTarget if value == 0 => o.target_mode = None,
                        ProfileTarget => set_mode(o.target_mode.get_or_insert_default(), value - 1),
                        PathMatch => {
                            p.match_target =
                                match_target(checked, target_value(&p.match_target).1.into())
                        }
                        ProfileMemory => {
                            o.memory_cleanup = (value > 0).then(|| memory_value(value - 1))
                        }
                        ProfileFn => o.fn_lock = (value > 0).then(|| lock_value(value - 1)),
                        ProfileTouchpad => {
                            o.touchpad_lock = (value > 0).then(|| lock_value(value - 1))
                        }
                        ProfileWin => o.win_key_lock = (value > 0).then(|| lock_value(value - 1)),
                        _ => unreachable!(),
                    }
                }
            }
        }
    }

    fn custom_mut(&mut self, individual: bool) -> Option<&mut CustomThermalProfile> {
        let mode = if individual {
            self.profile_mut()?.overrides.target_mode.as_mut()?
        } else {
            &mut self.draft.default_profile.target_mode
        };
        match mode {
            GameTargetMode::Custom(spec) => Some(spec),
            _ => None,
        }
    }

    fn set_fan(&mut self, individual: bool, value: i32) {
        if let Some(spec) = self.custom_mut(individual) {
            if fan_index(&spec.fan_strategy) == value {
                return;
            }
            spec.fan_strategy = match value {
                1 => GameFanStrategy::FullSpeed,
                2 => GameFanStrategy::Table {
                    levels: DEFAULT_FAN_TABLE,
                },
                _ => GameFanStrategy::FirmwareDefault,
            };
        }
    }

    fn set_fan_point(&mut self, index: usize, value: i32) {
        if let Some(CustomThermalProfile {
            fan_strategy: GameFanStrategy::Table { levels },
            ..
        }) = self.custom_mut(true)
            && let Some(point) = levels.get_mut(index)
        {
            *point = value.clamp(MIN_FAN_TABLE[index].into(), MAX_FAN_LEVEL.into()) as u16;
        }
    }
}

fn game_source_name(source: GameSource) -> &'static str {
    match source {
        GameSource::Steam => "Steam",
        GameSource::Epic => "Epic Games Store",
        GameSource::Ea => "EA app",
        GameSource::Ubisoft => "Ubisoft Connect",
        GameSource::CustomDir => "自选目录",
        GameSource::GameConfigStore => "Windows",
        GameSource::Profile => "已有配置",
        GameSource::DiscreteGpu => "独显",
    }
}

fn update_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, values: Vec<T>) {
    if values.len() != model.row_count() {
        model.set_vec(values);
    } else {
        for (i, value) in values.into_iter().enumerate() {
            if model.row_data(i).as_ref() != Some(&value) {
                model.set_row_data(i, value);
            }
        }
    }
}

fn mode_index(mode: &GameTargetMode) -> i32 {
    match mode {
        GameTargetMode::KeepCurrent => 0,
        GameTargetMode::Balanced => 1,
        GameTargetMode::Performance => 2,
        GameTargetMode::Custom(_) => 3,
    }
}

fn set_mode(mode: &mut GameTargetMode, index: i32) {
    if index != mode_index(mode) {
        *mode = match index {
            1 => GameTargetMode::Balanced,
            2 => GameTargetMode::Performance,
            3 => GameTargetMode::Custom(Default::default()),
            _ => GameTargetMode::KeepCurrent,
        };
    }
}

fn lock_index(action: TriStateAction) -> i32 {
    match action {
        TriStateAction::Keep => 0,
        TriStateAction::Enable => 1,
        TriStateAction::Disable => 2,
    }
}

fn lock_value(value: i32) -> TriStateAction {
    match value {
        1 => TriStateAction::Enable,
        2 => TriStateAction::Disable,
        _ => TriStateAction::Keep,
    }
}

fn memory_index(mode: MemoryCleanupMode) -> i32 {
    match mode {
        MemoryCleanupMode::Disabled => 0,
        MemoryCleanupMode::WorkingSetOnly => 1,
        MemoryCleanupMode::WorkingSetAndStandby => 2,
    }
}

fn memory_value(value: i32) -> MemoryCleanupMode {
    match value {
        1 => MemoryCleanupMode::WorkingSetOnly,
        2 => MemoryCleanupMode::WorkingSetAndStandby,
        _ => MemoryCleanupMode::Disabled,
    }
}

fn fan_index(fan: &GameFanStrategy) -> i32 {
    match fan {
        GameFanStrategy::FirmwareDefault => 0,
        GameFanStrategy::FullSpeed => 1,
        GameFanStrategy::Table { .. } => 2,
    }
}

fn thermal(mode: &GameTargetMode) -> Option<&CustomThermalProfile> {
    match mode {
        GameTargetMode::Custom(spec) => Some(spec),
        _ => None,
    }
}

fn target_value(target: &GameMatchTarget) -> (bool, &str) {
    match target {
        GameMatchTarget::Executable(s) => (false, s),
        GameMatchTarget::FullPath(s) => (true, s),
    }
}

fn match_target(full: bool, value: String) -> GameMatchTarget {
    if full {
        GameMatchTarget::FullPath(value)
    } else {
        GameMatchTarget::Executable(value)
    }
}

fn power_value(limits: &mut Vec<PowerSetting>, limit: PowerLimit, value: Option<u32>) {
    match (limits.iter().position(|entry| entry.limit == limit), value) {
        (Some(index), Some(watts)) => limits[index].watts = watts,
        (Some(index), None) => {
            limits.remove(index);
        }
        (None, Some(watts)) => limits.push(PowerSetting { limit, watts }),
        (None, None) => {}
    }
}

fn copy_custom(custom: &CustomPower) -> Option<CustomThermalProfile> {
    let fan_strategy = match (custom.fan_full_speed, custom.fan_table) {
        (Some(true), _) => GameFanStrategy::FullSpeed,
        (_, Some(levels)) if legion_common::validate_fan_table(&levels).is_ok() => {
            GameFanStrategy::Table { levels }
        }
        _ => GameFanStrategy::FirmwareDefault,
    };
    let power_limits: Vec<_> = custom
        .limits
        .iter()
        .filter(|state| state.accepts(state.watts))
        .map(|state| PowerSetting {
            limit: state.limit,
            watts: state.watts,
        })
        .collect();
    (!power_limits.is_empty() || custom.fan_full_speed.is_some() || custom.fan_table.is_some())
        .then_some(CustomThermalProfile {
            power_limits,
            fan_strategy,
        })
}

fn power_rows(spec: &CustomThermalProfile, custom: Option<&CustomPower>) -> Vec<GamePowerRow> {
    PowerLimit::ALL
        .into_iter()
        .enumerate()
        .filter_map(|(id, limit)| {
            let current = spec
                .power_limits
                .iter()
                .find(|setting| setting.limit == limit);
            let live =
                custom.and_then(|custom| custom.limits.iter().find(|item| item.limit == limit));
            let value = current.map(|s| s.watts).or_else(|| live.map(|l| l.watts))?;
            let discrete = live.filter(|item| item.step_watts == 0);
            let editable = live.is_some_and(|item| item.step_watts > 0 || !item.steps.is_empty());
            Some(GamePowerRow {
                id: id as i32,
                label: format!("{} ({})", limit.label(), limit.unit()).into(),
                included: current.is_some(),
                editable,
                value: value.min(i32::MAX as u32) as i32,
                low: live.map_or(0, |l| l.min_watts as i32),
                high: live.map_or(0, |l| l.max_watts as i32),
                step: live.map_or(1, |l| l.step_watts.max(1) as i32),
                choices: model(
                    discrete
                        .into_iter()
                        .flat_map(|l| l.steps.iter().map(|n| n.to_string().into())),
                ),
                choice_index: discrete
                    .and_then(|l| l.steps.iter().position(|&n| n == value))
                    .map_or(-1, |i| i as i32),
            })
        })
        .collect()
}

fn message(device: &Device, text: &str, error: bool) {
    device.set_game_error(error);
    device.set_game_message(text.into());
}

fn submit(device: &Device, send: &impl Fn(Request) -> bool, request: Request) -> bool {
    if device.get_game_busy() || !device.get_connected() || !device.get_game_live().supported {
        return false;
    }
    if send(request) {
        message(device, "", false);
        device.set_game_busy(true);
        true
    } else {
        message(device, "Agent 请求队列繁忙，请稍后重试。", true);
        false
    }
}

pub(crate) fn refresh(
    state: &mut ViewState,
    device: &Device,
    active: bool,
    send: impl Fn(Request) -> bool,
) {
    if state
        .game_editor
        .needs_read(active, state.latest.as_ref(), device)
        && !submit(device, &send, Request::Read)
    {
        state.game_editor.attempted = None;
    }
}

fn custom(state: &ViewState) -> Option<&CustomPower> {
    state.latest.as_ref()?.advanced.custom_power.as_ref()
}

pub(crate) fn bind(
    window: &AppWindow,
    state: &Rc<RefCell<ViewState>>,
    send: impl Fn(Request) -> bool + 'static,
) {
    let device = window.global::<Device>();
    let view = window.as_weak();
    let data = state.clone();
    device.on_game_action(move |action| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        let mut data = data.borrow_mut();
        let editor = &mut data.game_editor;
        if device.get_game_busy() || !device.get_connected() || !device.get_game_live().supported {
            return;
        }
        let request = match action {
            GameAction::Apply if editor.dirty() && !editor.stale => {
                if editor.draft.validate().is_err() {
                    message(
                        &device,
                        "配置无效：请检查游戏名称、.exe 路径及风扇曲线。",
                        true,
                    );
                    return;
                }
                let Some(base) = editor.base.clone() else {
                    return;
                };
                Request::Apply {
                    base: Box::new(base),
                    draft: editor.draft.clone(),
                }
            }
            GameAction::Discard if editor.stale || editor.base.is_none() => Request::Read,
            GameAction::Discard => {
                if let Some(base) = editor.base.clone() {
                    editor.accept(base);
                }
                message(&device, "已撤销修改。", false);
                data.game_editor.render(&device, custom(&data));
                return;
            }
            GameAction::Discover if editor.base.is_some() => Request::Discover,
            GameAction::Resume => Request::Resume,
            GameAction::Preview => Request::Preview,
            GameAction::Create | GameAction::Remove if editor.base.is_some() => {
                if action == GameAction::Create {
                    if let Err(error) = editor.create(None) {
                        message(&device, error, true);
                    }
                    if device.get_library_enabled() && device.get_library_auto_scan() {
                        submit(&device, &send, Request::Discover);
                    }
                } else {
                    editor.remove();
                }
                data.game_editor.render(&device, custom(&data));
                return;
            }
            _ => return,
        };
        submit(&device, &send, request);
    });

    // All edit callbacks share the same guard and re-project the typed draft.
    macro_rules! edit {
        ($name:ident, |$editor:ident, $custom:ident, $device:ident $(, $arg:ident)*| $body:block) => {{
            let data = state.clone();
            let view = window.as_weak();
            device.$name(move |$($arg),*| {
                let Some(window) = view.upgrade() else { return };
                let $device = window.global::<Device>();
                if !$device.get_game_editable() { return; }
                let mut data = data.borrow_mut();
                let ViewState { game_editor: $editor, latest, .. } = &mut *data;
                let $custom = latest.as_ref().and_then(|snapshot| snapshot.advanced.custom_power.as_ref());
                message(&$device, "", false);
                $body
                $editor.render(&$device, $custom);
            });
        }};
    }
    edit!(on_game_option, |editor, live, device, key, value| {
        editor.set_option(key, value);
    });
    edit!(on_game_text, |editor, live, device, key, value| {
        editor.set_text(key, &value);
    });
    edit!(on_game_select, |editor, live, device, index| {
        if let Ok(index) = usize::try_from(index)
            && index < editor.draft.profiles.len()
        {
            editor.selected = Some(index);
        }
    });
    let import_view = window.as_weak();
    edit!(on_game_import, |editor, live, device, index| {
        if let Ok(index) = usize::try_from(index)
            && let Some(game) = editor.discoveries.get(index).cloned()
        {
            if !device.get_mock()
                && let Some(path) = &game.full_path
            {
                let Some(window) = import_view.upgrade() else {
                    return;
                };
                if !crate::release_controls::confirm(
                    &window,
                    &format!("确认导入此启动程序？\n\n{path}"),
                ) {
                    return;
                }
                if legion_trust::lock_path(std::path::Path::new(path), false).is_err() {
                    message(&device, "游戏路径已更改或不可访问，请重新扫描。", true);
                    return;
                }
            }
            match editor.create(Some(game)) {
                Ok(()) => message(&device, "已导入，点击「应用配置」后生效。", false),
                Err(error) => message(&device, error, true),
            }
        }
    });
    edit!(on_game_copy_custom, |editor, live, device, individual| {
        if let Some(imported) = live.and_then(copy_custom)
            && let Some(spec) = editor.custom_mut(individual)
        {
            for setting in imported.power_limits {
                power_value(&mut spec.power_limits, setting.limit, Some(setting.watts));
            }
            spec.fan_strategy = imported.fan_strategy;
            message(&device, "已导入当前自定义模式参数。", false);
        }
    });
    edit!(on_game_set_fan, |editor,
                            live,
                            device,
                            individual,
                            index| {
        editor.set_fan(individual, index);
    });
    edit!(
        on_game_set_fan_point,
        |editor, live, device, index, value| {
            if let Ok(i) = usize::try_from(index) {
                editor.set_fan_point(i, value);
            }
        }
    );
    edit!(on_game_set_power, |editor,
                              live,
                              device,
                              id,
                              included,
                              value| {
        if let Ok(index) = usize::try_from(id)
            && let Some(&limit) = PowerLimit::ALL.get(index)
            && let Some(spec) = editor.custom_mut(true)
        {
            if !included {
                power_value(&mut spec.power_limits, limit, None);
            } else if let Some(range) =
                live.and_then(|power| power.limits.iter().find(|item| item.limit == limit))
            {
                let watts = if value < 0 {
                    range
                        .steps
                        .get((-1_i64 - i64::from(value)) as usize)
                        .copied()
                } else {
                    Some(value as u32)
                };
                if let Some(watts) = watts.filter(|&watts| range.accepts(watts)) {
                    power_value(&mut spec.power_limits, limit, Some(watts));
                } else {
                    message(&device, "此限值不符合设备支持的范围或步长。", true);
                }
            }
        }
    });
    let editor = &state.borrow().game_editor;
    device.set_game_profiles(editor.profile_labels.clone().into());
    device.set_game_power(editor.power.clone().into());
    device.set_game_fan_points(editor.fan_points.clone().into());
}

#[cfg(all(test, debug_assertions))]
mod tests;
