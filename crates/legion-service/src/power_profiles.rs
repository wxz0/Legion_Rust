//! Agent-owned Custom-mode power profiles. Saving never switches modes; the active profile is
//! written whenever the user (UI, hotkey or an automation rule) enters Custom mode.
use super::*;
use legion_common::{
    DEFAULT_POWER_PROFILE_ID, MAX_POWER_PROFILES, PowerPlan, PowerProfile, PowerProfiles,
    ProfileChanges, is_valid_profile_name, resolve_power_profile,
};

const FILE: &str = "power_profiles.json";
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Default)]
pub(crate) enum Storage {
    #[default]
    Memory,
    #[cfg(windows)]
    User(Option<std::path::PathBuf>),
}

impl Storage {
    fn read(&self) -> std::io::Result<Option<PowerProfiles>> {
        match self {
            Self::Memory => Ok(None),
            #[cfg(windows)]
            Self::User(dir) => user_config::as_user(dir.as_deref(), FILE, |path| {
                match user_config::read(path, MAX_BYTES)? {
                    Some(data) => serde_json::from_slice(&data)
                        .map(Some)
                        .map_err(std::io::Error::other),
                    None => Ok(None),
                }
            }),
        }
    }

    fn save(&self, _value: &PowerProfiles) -> Result<(), HalError> {
        #[cfg(windows)]
        if let Self::User(dir) = self {
            let bytes =
                serde_json::to_vec_pretty(_value).map_err(|e| HalError::Backend(e.to_string()))?;
            user_config::as_user(dir.as_deref(), FILE, |path| {
                user_config::save(path, MAX_BYTES, &bytes)
            })
            .map_err(|e| HalError::Backend(format!("power profiles: {e}")))?;
        }
        Ok(())
    }
}

/// Where Windows power plans are read and selected.
pub(crate) enum Plans {
    /// A mock Agent pretends Lenovo's three plans exist and remembers the selection.
    Mock(Option<String>),
    #[cfg(windows)]
    Windows,
}

impl Default for Plans {
    fn default() -> Self {
        Self::Mock(None)
    }
}

impl Plans {
    fn available(&self) -> Vec<PowerPlan> {
        match self {
            Self::Mock(_) => PowerPlan::LENOVO.to_vec(),
            #[cfg(windows)]
            Self::Windows => PowerPlan::LENOVO
                .into_iter()
                .filter(|plan| {
                    plan.guid()
                        .is_some_and(legion_hal::backends::power_plan::exists)
                })
                .collect(),
        }
    }

    fn active(&self) -> Option<String> {
        match self {
            Self::Mock(active) => active.clone(),
            #[cfg(windows)]
            Self::Windows => legion_hal::backends::power_plan::active(),
        }
    }

    fn set(&mut self, guid: &str) -> Result<(), HalError> {
        match self {
            Self::Mock(active) => {
                *active = Some(guid.to_ascii_lowercase());
                Ok(())
            }
            #[cfg(windows)]
            Self::Windows => legion_hal::backends::power_plan::set_active(guid),
        }
    }
}

#[derive(Default)]
pub(crate) struct Store {
    storage: Storage,
    profiles: PowerProfiles,
    plans: Plans,
    /// Profiles take effect only after the Agent loaded them, never in a bare service.
    loaded: bool,
}

/// What a profile change should do to the hardware afterwards.
enum Follow {
    Nothing,
    WriteActive,
}

impl Store {
    fn commit(&mut self, next: PowerProfiles) -> Result<(), HalError> {
        let next = next.normalized();
        self.storage.save(&next)?;
        self.profiles = next;
        Ok(())
    }
}

fn next_id(profiles: &mut PowerProfiles) -> Result<String, HalError> {
    // Earlier builds reused profile-N, including IDs still referenced by game rules.
    loop {
        let serial = profiles.next_profile_id;
        profiles.next_profile_id = serial.checked_add(1).ok_or(HalError::InvalidValue)?;
        let id = format!("custom-{serial}");
        if profiles.find(&id).is_none() {
            return Ok(id);
        }
    }
}

fn checked_name(
    profiles: &PowerProfiles,
    name: &str,
    own: Option<&str>,
) -> Result<String, HalError> {
    let name = name.trim();
    if !is_valid_profile_name(name)
        || profiles.profiles.iter().any(|profile| {
            Some(profile.id.as_str()) != own && profile.name.eq_ignore_ascii_case(name)
        })
    {
        return Err(HalError::InvalidValue);
    }
    Ok(name.to_owned())
}

/// Accepts only limits the firmware exposes, each once, each on a value it accepts, and a
/// combination whose CPU limits stay ordered.
fn checked_limits(
    snapshot: &Snapshot,
    limits: Vec<PowerSetting>,
) -> Result<Vec<PowerSetting>, HalError> {
    let Some(power) = snapshot.advanced.custom_power.as_ref() else {
        return Err(HalError::Unsupported);
    };
    let mut seen = std::collections::BTreeSet::new();
    for setting in &limits {
        let accepted = power
            .limits
            .iter()
            .any(|state| state.limit == setting.limit && state.accepts(setting.watts));
        if !accepted || !seen.insert(setting.limit as u8) {
            return Err(HalError::InvalidValue);
        }
    }
    let mut target = power.limits.clone();
    let candidate = PowerProfile {
        limits: limits.clone(),
        ..PowerProfile::default()
    };
    for resolved in resolve_power_profile(Some(&candidate), &power.limits) {
        if let Some(state) = target
            .iter_mut()
            .find(|state| state.limit == resolved.setting.limit)
        {
            state.watts = resolved.setting.watts;
        }
    }
    for state in &target {
        legion_hal::validate_power_limit(&target, state.limit, state.watts)?;
    }
    Ok(limits)
}

impl<H: Hardware> LegionService<H> {
    /// Loads saved profiles. Real hardware always uses the interactive user's data folder; a
    /// mock Agent persists only into an explicitly isolated directory.
    pub async fn initialize_power_profiles(&self, mock_dir: Option<std::path::PathBuf>) {
        let snapshot = self.hardware.lock().await.0.snapshot();
        let mut store = self.profiles.lock().unwrap();
        #[cfg(windows)]
        if !snapshot.mock {
            store.storage = Storage::User(None);
            store.plans = Plans::Windows;
        } else if mock_dir.is_some() {
            store.storage = Storage::User(mock_dir);
        }
        #[cfg(not(windows))]
        let _ = mock_dir;
        if let Plans::Mock(active @ None) = &mut store.plans {
            let mode = snapshot
                .performance_mode
                .unwrap_or(PerformanceMode::Balanced);
            *active = PowerPlan::for_mode(mode).guid().map(str::to_owned);
        }
        store.profiles = match store.storage.read() {
            Ok(Some(saved)) => saved.normalized(),
            Ok(None) => PowerProfiles::default(),
            Err(error) => {
                // A damaged file must not block the Agent; it stays untouched until a save.
                tracing::warn!(%error, "power profiles not loaded; using defaults");
                PowerProfiles::default()
            }
        };
        store.loaded = true;
        let profiles = store.profiles.clone();
        let plans = store.plans.available();
        drop(store);
        self.state.send_if_modified(|state| {
            let extensions = state.extensions.get_or_insert_with(Default::default);
            if extensions.power_plans == plans {
                return false;
            }
            extensions.power_plans = plans;
            true
        });
        self.publish_power_profiles(profiles);
    }

    pub(crate) fn active_power_plan(&self) -> Option<String> {
        self.profiles.lock().unwrap().plans.active()
    }

    pub(crate) fn replace_power_plan_guid(
        &self,
        current: &str,
        next: &str,
    ) -> Result<bool, HalError> {
        let mut store = self.profiles.lock().unwrap();
        let active = store
            .plans
            .active()
            .ok_or_else(|| HalError::Backend("active power plan could not be read".into()))?;
        if !active.eq_ignore_ascii_case(current) {
            return Ok(false);
        }
        store.plans.set(next)?;
        Ok(true)
    }

    /// Returns the previous selection if an installed Lenovo plan was switched.
    fn select_power_plan(&self, plan: PowerPlan) -> Result<Option<String>, HalError> {
        let Some(guid) = plan.guid() else {
            return Ok(None);
        };
        let mut store = self.profiles.lock().unwrap();
        if !store.loaded || !store.plans.available().contains(&plan) {
            if store.loaded {
                tracing::warn!(?plan, "Lenovo power plan is not installed; skipped");
            }
            return Ok(None);
        }
        let previous = store
            .plans
            .active()
            .ok_or_else(|| HalError::Backend("active power plan could not be read".into()))?;
        if previous.eq_ignore_ascii_case(guid) {
            return Ok(None);
        }
        store.plans.set(guid)?;
        Ok(Some(previous))
    }

    /// Official mode -> Lenovo plan, when linking is enabled.
    pub(crate) fn link_power_plan(&self, mode: PerformanceMode) {
        let linked = {
            let store = self.profiles.lock().unwrap();
            store.loaded && store.profiles.link_power_plans
        };
        if linked && let Err(error) = self.select_power_plan(PowerPlan::for_mode(mode)) {
            tracing::warn!(%error, ?mode, "could not select power plan");
        }
    }

    fn publish_power_profiles(&self, profiles: PowerProfiles) {
        self.state.send_if_modified(|state| {
            let extensions = state.extensions.get_or_insert_with(Default::default);
            if extensions.power_profiles.as_ref() == Some(&profiles) {
                return false;
            }
            extensions.power_profiles = Some(profiles);
            true
        });
    }

    pub(crate) fn set_power_profile_apply_failed(&self, failed: bool) {
        self.state.send_if_modified(|state| {
            if state
                .extensions
                .as_ref()
                .is_some_and(|ext| ext.power_profile_apply_failed)
                == failed
            {
                return false;
            }
            state
                .extensions
                .get_or_insert_with(Default::default)
                .power_profile_apply_failed = failed;
            true
        });
    }

    /// Writes the active profile if Custom mode is on. Call with the hardware lock held.
    pub(crate) async fn write_active_profile(
        &self,
        hardware: &mut H,
        arbiter: &mut Arbiter,
        origin: &ControlOrigin,
    ) -> Result<(), HalError> {
        let profile = {
            let store = self.profiles.lock().unwrap();
            store
                .loaded
                .then(|| store.profiles.active_profile().cloned())
                .flatten()
        };
        if let Some(profile) = profile {
            self.write_profile(hardware, arbiter, origin, &profile, || Ok(()))
                .await?;
        }
        Ok(())
    }

    /// Apply the candidate before committing it and restore the readback if a later step fails.
    async fn write_profile(
        &self,
        hardware: &mut H,
        arbiter: &mut Arbiter,
        origin: &ControlOrigin,
        profile: &PowerProfile,
        commit: impl FnOnce() -> Result<(), HalError>,
    ) -> Result<(), HalError> {
        let Some(before) = hardware
            .snapshot()
            .advanced
            .custom_power
            .filter(|power| power.active)
        else {
            return commit();
        };
        let limits: Vec<_> = resolve_power_profile(Some(profile), &before.limits)
            .into_iter()
            .map(|resolved| resolved.setting)
            .collect();
        let (table, full_speed) = profile.fan.target();
        if let Err(error) = self.write_limits(hardware, arbiter, origin, &limits).await {
            if hardware.snapshot().advanced.custom_power.as_ref() != Some(&before) {
                self.set_power_profile_apply_failed(true);
            }
            return Err(error);
        }
        let mut previous_plan = None;
        let result = async {
            self.write_fan(hardware, arbiter, origin, Some(table), Some(full_speed))
                .await?;
            previous_plan = self.select_power_plan(profile.power_plan)?;
            commit()
        }
        .await;
        if let Err(error) = result {
            let mut rollback_failed = false;
            if let (Some(guid), Some(previous)) = (profile.power_plan.guid(), previous_plan)
                && let Err(error) = self.replace_power_plan_guid(guid, &previous)
            {
                tracing::warn!(%error, "could not roll back the power plan");
                rollback_failed = true;
            }
            if let Err(error) = self
                .write_fan(
                    hardware,
                    arbiter,
                    origin,
                    before.fan_table,
                    before.fan_full_speed,
                )
                .await
            {
                tracing::warn!(%error, "could not roll back the profile fan settings");
            }
            let original: Vec<_> = before
                .limits
                .iter()
                .map(|limit| PowerSetting {
                    limit: limit.limit,
                    watts: limit.watts,
                })
                .collect();
            if let Err(error) = self
                .write_limits(hardware, arbiter, origin, &original)
                .await
            {
                tracing::warn!(%error, "could not roll back the profile power limits");
            }
            if rollback_failed
                || hardware.snapshot().advanced.custom_power.as_ref() != Some(&before)
            {
                self.set_power_profile_apply_failed(true);
            }
            return Err(error);
        }
        if *origin == ControlOrigin::User
            && (previous_plan.is_some()
                || hardware.snapshot().advanced.custom_power.as_ref() != Some(&before))
        {
            let _ = self.manual_overrides.send(ManualOverrideEvent::ThermalMode);
        }
        Ok(())
    }

    /// Writes a profile's fan setting in Custom mode. The firmware turns full speed off by
    /// itself before accepting a table and verifies the table by reading it back.
    async fn write_fan(
        &self,
        hardware: &mut H,
        arbiter: &mut Arbiter,
        origin: &ControlOrigin,
        table: Option<[u16; 10]>,
        full_speed: Option<bool>,
    ) -> Result<(), HalError> {
        let snapshot = hardware.snapshot();
        let Some(power) = snapshot
            .advanced
            .custom_power
            .as_ref()
            .filter(|power| power.active)
        else {
            return Ok(());
        };
        let mut commands = Vec::new();
        let table_changed = if let Some(table) = table
            && power.fan_table.is_some()
            && (power.fan_table != Some(table)
                || (full_speed == Some(false) && power.fan_full_speed == Some(true)))
        {
            commands.push(AdvancedAction::FanTable { levels: table });
            true
        } else {
            false
        };
        if let Some(enabled) = full_speed
            && let Some(current) = power.fan_full_speed
            && enabled != (current && !table_changed)
        {
            commands.push(AdvancedAction::FanFullSpeed { enabled });
        }
        for command in commands {
            let action = ControlAction::Device { command };
            let before = hardware.snapshot();
            arbiter.check(&action, origin, Instant::now())?;
            write(hardware, action.clone()).await?;
            arbiter.set(action, origin.clone(), &before, Instant::now());
        }
        Ok(())
    }

    async fn change_profiles(
        &self,
        edit: impl FnOnce(&PowerProfiles, &Snapshot) -> Result<(PowerProfiles, Follow), HalError>,
    ) -> Result<Snapshot, HalError> {
        let mut controlled = self.hardware.lock().await;
        let (hardware, arbiter, gpu) = &mut *controlled;
        let current = hardware.snapshot();
        let (next, follow) = {
            let store = self.profiles.lock().unwrap();
            if !store.loaded {
                return Err(HalError::Unsupported);
            }
            edit(&store.profiles, &current)?
        };
        let profile = match follow {
            Follow::Nothing => None,
            Follow::WriteActive => next.active_profile().cloned(),
        };
        let commit = || {
            let mut store = self.profiles.lock().unwrap();
            store.commit(next)?;
            self.publish_power_profiles(store.profiles.clone());
            Ok(())
        };
        let result = if let Some(profile) = profile {
            let result = self
                .write_profile(hardware, arbiter, &ControlOrigin::User, &profile, commit)
                .await;
            if result.is_ok() {
                self.set_power_profile_apply_failed(false);
            }
            result
        } else {
            commit()
        };
        let snapshot = self.publish(gpu.snapshot(hardware.snapshot()));
        result.map(|()| snapshot)
    }

    /// Creates (`id == None`) or updates a profile. `limits == None` keeps the stored values.
    /// When the saved profile is the active one and Custom mode is on, it is written at once.
    pub async fn save_power_profile(
        &self,
        id: Option<String>,
        name: String,
        changes: ProfileChanges,
    ) -> Result<Snapshot, HalError> {
        self.change_profiles(|profiles, snapshot| {
            let mut next = profiles.clone();
            let tuning_changed =
                changes.limits.is_some() || changes.fan.is_some() || changes.power_plan.is_some();
            let limits = changes
                .limits
                .map(|limits| checked_limits(snapshot, limits))
                .transpose()?;
            if let Some(fan) = &changes.fan {
                fan.validate()?;
            }
            let id = match id {
                Some(id) => {
                    let name = checked_name(profiles, &name, Some(&id))?;
                    let profile = next
                        .profiles
                        .iter_mut()
                        .find(|profile| profile.id == id)
                        .ok_or(HalError::InvalidValue)?;
                    profile.name = name;
                    if let Some(limits) = limits {
                        profile.limits = limits;
                    }
                    if let Some(fan) = changes.fan {
                        profile.fan = fan;
                    }
                    if let Some(plan) = changes.power_plan {
                        profile.power_plan = plan;
                    }
                    id
                }
                None => {
                    if next.profiles.len() >= MAX_POWER_PROFILES {
                        return Err(HalError::InvalidValue);
                    }
                    let name = checked_name(profiles, &name, None)?;
                    let id = next_id(&mut next)?;
                    next.profiles.push(PowerProfile {
                        id: id.clone(),
                        name,
                        limits: limits.unwrap_or_default(),
                        fan: changes.fan.unwrap_or_default(),
                        power_plan: changes.power_plan.unwrap_or_default(),
                    });
                    id
                }
            };
            let follow = if tuning_changed && id == next.active {
                Follow::WriteActive
            } else {
                Follow::Nothing
            };
            Ok((next, follow))
        })
        .await
    }

    /// Removes a profile; the default profile cannot be removed. Deleting the active profile
    /// makes the default profile active (and written, when Custom mode is on).
    pub async fn delete_power_profile(&self, id: String) -> Result<Snapshot, HalError> {
        self.change_profiles(|profiles, _| {
            if id == DEFAULT_POWER_PROFILE_ID || profiles.find(&id).is_none() {
                return Err(HalError::InvalidValue);
            }
            let mut next = profiles.clone();
            next.profiles.retain(|profile| profile.id != id);
            let follow = if next.active == id {
                next.active = DEFAULT_POWER_PROFILE_ID.into();
                Follow::WriteActive
            } else {
                Follow::Nothing
            };
            Ok((next, follow))
        })
        .await
    }

    /// Turns linking of official modes to Lenovo's power plans on or off. Turning it on selects
    /// the plan of the current official mode right away.
    pub async fn set_link_power_plans(&self, enabled: bool) -> Result<Snapshot, HalError> {
        let snapshot = self
            .change_profiles(|profiles, _| {
                let mut next = profiles.clone();
                next.link_power_plans = enabled;
                Ok((next, Follow::Nothing))
            })
            .await?;
        if let Some(mode) = snapshot.performance_mode.filter(|_| enabled) {
            self.link_power_plan(mode);
        }
        Ok(self.snapshot())
    }

    /// Chooses the profile written when Custom mode is entered; applied now if Custom is on.
    pub async fn set_active_power_profile(&self, id: String) -> Result<Snapshot, HalError> {
        self.change_profiles(|profiles, _| {
            if profiles.find(&id).is_none() {
                return Err(HalError::InvalidValue);
            }
            let mut next = profiles.clone();
            next.active = id;
            Ok((next, Follow::WriteActive))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legion_common::{DEFAULT_POWER_PROFILE_NAME, PowerLimit, ProfileFan};
    use legion_hal::MockHardware;

    fn setting(limit: PowerLimit, watts: u32) -> PowerSetting {
        PowerSetting { limit, watts }
    }

    fn only_limits(limits: Vec<PowerSetting>) -> ProfileChanges {
        ProfileChanges {
            limits: Some(limits),
            ..ProfileChanges::default()
        }
    }

    fn profiles(service: &LegionService<MockHardware>) -> PowerProfiles {
        service
            .snapshot()
            .extensions
            .and_then(|ext| ext.power_profiles)
            .unwrap()
    }

    fn live(service: &LegionService<MockHardware>, limit: PowerLimit) -> u32 {
        service
            .snapshot()
            .advanced
            .custom_power
            .unwrap()
            .limits
            .iter()
            .find(|state| state.limit == limit)
            .unwrap()
            .watts
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn deleted_profile_id_stays_unassigned_after_agent_restart() {
        let dir = tempfile::tempdir().unwrap();
        let service = LegionService::new(MockHardware::default());
        service
            .initialize_power_profiles(Some(dir.path().into()))
            .await;
        service
            .save_power_profile(None, "First".into(), ProfileChanges::default())
            .await
            .unwrap();
        let deleted = profiles(&service).profiles[1].id.clone();
        service.delete_power_profile(deleted.clone()).await.unwrap();
        drop(service);

        let service = LegionService::new(MockHardware::default());
        service
            .initialize_power_profiles(Some(dir.path().into()))
            .await;
        service
            .save_power_profile(None, "Second".into(), ProfileChanges::default())
            .await
            .unwrap();
        let saved = profiles(&service);
        assert_ne!(saved.profiles[1].id, deleted);
        assert_eq!(saved.find(&deleted), None);
        assert_eq!(saved.resolve_id(Some(&deleted)), saved.active_profile());
        assert_eq!(saved.resolve_id(Some("profile-1")), saved.active_profile());
    }

    #[tokio::test]
    async fn saving_outside_custom_mode_only_stores_and_custom_entry_writes_the_active_profile() {
        let service = LegionService::new(MockHardware::default());
        service.initialize_power_profiles(None).await;
        let initial = profiles(&service);
        assert_eq!(initial.active, DEFAULT_POWER_PROFILE_ID);
        assert_eq!(initial.profiles[0].name, DEFAULT_POWER_PROFILE_NAME);

        service
            .save_power_profile(
                Some(DEFAULT_POWER_PROFILE_ID.into()),
                DEFAULT_POWER_PROFILE_NAME.into(),
                only_limits(vec![setting(PowerLimit::CpuPl1, 50)]),
            )
            .await
            .unwrap();
        let before = service.snapshot();
        assert_ne!(before.performance_mode, None);
        assert!(!before.advanced.custom_power.as_ref().unwrap().active);
        assert_eq!(
            live(&service, PowerLimit::CpuPl1),
            45,
            "nothing written outside Custom"
        );

        service
            .apply_advanced(AdvancedAction::ActivateCustomMode)
            .await
            .unwrap();
        // The stored value is used; every other limit starts from the Extreme-mode value.
        assert_eq!(live(&service, PowerLimit::CpuPl1), 50);
        assert_eq!(live(&service, PowerLimit::CpuPl2), 115);
        assert_eq!(live(&service, PowerLimit::GpuTgp), 120);
        assert_eq!(
            live(&service, PowerLimit::GpuBoost),
            15,
            "20 W is a tie and rounds down"
        );
    }

    #[tokio::test]
    async fn active_profile_switches_apply_in_custom_mode_and_deleting_falls_back_to_default() {
        let service = LegionService::new(MockHardware::default());
        service.initialize_power_profiles(None).await;
        service
            .apply_advanced(AdvancedAction::ActivateCustomMode)
            .await
            .unwrap();
        service
            .save_power_profile(
                None,
                "静音办公".into(),
                only_limits(vec![setting(PowerLimit::CpuPl1, 30)]),
            )
            .await
            .unwrap();
        let quiet = profiles(&service).profiles[1].id.clone();
        assert_eq!(
            live(&service, PowerLimit::CpuPl1),
            65,
            "a non-active save is not written"
        );

        service
            .set_active_power_profile(quiet.clone())
            .await
            .unwrap();
        assert_eq!(live(&service, PowerLimit::CpuPl1), 30);

        assert!(
            service
                .save_power_profile(None, "静音办公".into(), ProfileChanges::default())
                .await
                .is_err(),
            "names stay unique"
        );
        assert!(
            service
                .delete_power_profile(DEFAULT_POWER_PROFILE_ID.into())
                .await
                .is_err()
        );
        service.delete_power_profile(quiet).await.unwrap();
        assert_eq!(profiles(&service).active, DEFAULT_POWER_PROFILE_ID);
        assert_eq!(live(&service, PowerLimit::CpuPl1), 65);
    }

    #[tokio::test]
    async fn custom_entry_writes_fan_and_plan_and_official_modes_link_their_plans() {
        const CURVE: [u16; 10] = [1, 1, 2, 3, 4, 5, 6, 8, 9, 10];
        let service = LegionService::new(MockHardware::default());
        service.initialize_power_profiles(None).await;
        let plans = service.snapshot().extensions.unwrap().power_plans;
        assert_eq!(plans, PowerPlan::LENOVO);
        let plan = |plan: PowerPlan| plan.guid().map(str::to_owned);

        service
            .set_performance(PerformanceMode::Performance)
            .await
            .unwrap();
        assert_eq!(service.active_power_plan(), plan(PowerPlan::Performance));

        service
            .save_power_profile(
                Some(DEFAULT_POWER_PROFILE_ID.into()),
                DEFAULT_POWER_PROFILE_NAME.into(),
                ProfileChanges {
                    fan: Some(ProfileFan::Table { levels: CURVE }),
                    power_plan: Some(PowerPlan::Quiet),
                    ..ProfileChanges::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            service.active_power_plan(),
            plan(PowerPlan::Performance),
            "saving outside Custom changes nothing"
        );
        service
            .apply_advanced(AdvancedAction::ActivateCustomMode)
            .await
            .unwrap();
        let power = service.snapshot().advanced.custom_power.unwrap();
        assert_eq!(power.fan_table, Some(CURVE));
        assert_eq!(power.fan_full_speed, Some(false));
        assert_eq!(service.active_power_plan(), plan(PowerPlan::Quiet));

        // Saving the active profile in Custom mode applies the fan at once.
        service
            .save_power_profile(
                Some(DEFAULT_POWER_PROFILE_ID.into()),
                DEFAULT_POWER_PROFILE_NAME.into(),
                ProfileChanges {
                    fan: Some(ProfileFan::FullSpeed),
                    ..ProfileChanges::default()
                },
            )
            .await
            .unwrap();
        let power = service.snapshot().advanced.custom_power.unwrap();
        assert_eq!(power.fan_full_speed, Some(true));
        assert!(
            service
                .save_power_profile(
                    Some(DEFAULT_POWER_PROFILE_ID.into()),
                    DEFAULT_POWER_PROFILE_NAME.into(),
                    ProfileChanges {
                        fan: Some(ProfileFan::Table {
                            levels: [5, 4, 3, 2, 1, 1, 1, 1, 3, 5]
                        }),
                        ..ProfileChanges::default()
                    },
                )
                .await
                .is_err(),
            "a decreasing curve is rejected"
        );

        service.set_link_power_plans(false).await.unwrap();
        service
            .set_performance(PerformanceMode::Balanced)
            .await
            .unwrap();
        assert_eq!(service.active_power_plan(), plan(PowerPlan::Quiet));
        service.set_link_power_plans(true).await.unwrap();
        assert_eq!(service.active_power_plan(), plan(PowerPlan::Balanced));
    }

    #[tokio::test]
    async fn rejects_values_the_firmware_does_not_accept_or_misordered_cpu_limits() {
        let service = LegionService::new(MockHardware::default());
        service.initialize_power_profiles(None).await;
        let save = |limits| {
            service.save_power_profile(
                Some(DEFAULT_POWER_PROFILE_ID.into()),
                DEFAULT_POWER_PROFILE_NAME.into(),
                only_limits(limits),
            )
        };
        assert!(save(vec![setting(PowerLimit::CpuPl1, 47)]).await.is_err());
        assert!(save(vec![setting(PowerLimit::GpuBoost, 10)]).await.is_err());
        assert!(
            save(vec![
                setting(PowerLimit::CpuPl1, 70),
                setting(PowerLimit::CpuPl2, 60)
            ])
            .await
            .is_err()
        );
        assert!(save(vec![setting(PowerLimit::CpuPl1, 60)]).await.is_ok());
    }
}
