use super::*;
use crate::{
    GpuOverclockBackend,
    backends::{
        interactive_user,
        nvapi::oc::{Route, Session},
        wmi::WmiHandle,
    },
};
use legion_common::{AdvancedAction, GpuOverclockState};

#[derive(Clone)]
pub struct NvApiGpuOc {
    id: String,
    state: GpuOverclockState,
    route: Route,
}

impl NvApiGpuOc {
    pub async fn detect(wmi: &WmiHandle) -> Result<Self, HalError> {
        let mut ids = card_ids()?;
        if ids.len() != 1 {
            return Err(HalError::Unsupported);
        }
        let id = ids.remove(0);
        let mut state = wmi.gpu_oc_settings().await?;
        state.asleep = device_power(&id).ok() != Some(PowerDeviceD0);
        Ok(Self {
            id,
            state,
            route: Route::default(),
        })
    }

    // Periodic refresh uses Windows power metadata only. Never start a
    // vendor sampling session for a passive subscriber.
    pub fn refresh_power(&mut self) {
        self.state.asleep = device_power(&self.id).ok() != Some(PowerDeviceD0);
        if !power_status().is_ok_and(|s| s.ACLineStatus == 1) {
            self.state.ac_fit = false;
        }
        if self.state.asleep || !self.state.ac_fit {
            self.state.invalidate_offsets();
        }
    }

    pub async fn refresh(&mut self, wmi: &WmiHandle, probe: bool) -> Result<(), HalError> {
        // A failed refresh or mode transition must not replay another mode's reading.
        self.state.invalidate_offsets();
        self.state.firmware_feature_id = None;
        self.state.firmware_value = None;
        let mut state = wmi.gpu_oc_settings().await?;
        state.enabled = self.state.enabled;
        self.state = state;
        self.refresh_power();
        if probe && !self.state.asleep && self.state.ac_fit && self.state.mode_allowed {
            let id = self.id.clone();
            let route = self.route;
            let mut state = self.state.clone();
            self.state = tokio::task::spawn_blocking(move || {
                with_session(&id, |session| session.probe(&mut state, route))?;
                Ok::<_, HalError>(state)
            })
            .await
            .map_err(|e| HalError::Backend(e.to_string()))??;
        }
        Ok(())
    }

    pub async fn apply(&mut self, wmi: &WmiHandle, action: AdvancedAction) -> Result<(), HalError> {
        if !interactive_user::agent_elevated() {
            return Err(HalError::AccessDenied);
        }
        self.refresh(wmi, false).await?;
        let mut backend = self.clone();
        let (updated, result) = tokio::task::spawn_blocking(move || {
            let result = match action {
                AdvancedAction::SetGpuOverclock { enabled } => backend.set_enabled(enabled),
                AdvancedAction::SetGpuOcOffsets { core_mhz, mem_mhz } => {
                    backend.set_offsets(core_mhz, mem_mhz)
                }
                AdvancedAction::ApplyGpuOcDefaults => backend.apply_defaults(),
                AdvancedAction::ResetGpuOverclock => backend.reset(),
                _ => Err(HalError::Unsupported),
            };
            (backend, result)
        })
        .await
        .map_err(|e| HalError::Backend(e.to_string()))?;
        *self = updated;
        if matches!(result, Err(HalError::GpuAsleep)) {
            self.state.asleep = true;
        }
        result
    }
}

fn with_session(
    id: &str,
    action: impl FnOnce(Session<'_>) -> Result<(), HalError>,
) -> Result<(), HalError> {
    let ready = || device_power(id).ok() == Some(PowerDeviceD0);
    if !ready() {
        return Err(HalError::GpuAsleep);
    }
    let api = NvApi::open().ok_or(HalError::Unsupported)?;
    if !ready() {
        return Err(HalError::GpuAsleep);
    }
    let gpu = api.single_gpu().ok_or(HalError::Unsupported)?;
    action(Session {
        api: &api,
        gpu,
        ready: &ready,
    })
}

impl GpuOverclockBackend for NvApiGpuOc {
    fn state(&self) -> GpuOverclockState {
        self.state.clone()
    }
    fn set_enabled(&mut self, enabled: bool) -> Result<(), HalError> {
        if enabled {
            self.apply_defaults()?;
        } else {
            self.reset()?;
        }
        self.state.enabled = enabled;
        Ok(())
    }
    fn set_offsets(&mut self, core: i32, mem: i32) -> Result<(), HalError> {
        crate::validate_gpu_offsets(&self.state, core, mem)?;
        if (core, mem) != (0, 0) && power_status()?.ACLineStatus != 1 {
            return Err(HalError::RequiresAc);
        }
        with_session(&self.id, |session| {
            session.write(&mut self.state, &mut self.route, [core, mem])
        })?;
        self.state.record_offsets([core, mem]);
        self.state.enabled |= self.state.active;
        Ok(())
    }
    fn apply_defaults(&mut self) -> Result<(), HalError> {
        self.set_offsets(
            self.state.core_default_oc_mhz,
            self.state.mem_default_oc_mhz,
        )
    }
    fn reset(&mut self) -> Result<(), HalError> {
        self.set_offsets(0, 0)
    }
}
