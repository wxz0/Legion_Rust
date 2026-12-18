//! Serialized with hardware commands. Saved offsets are preferences, never
//! authorization to apply an overclock on Agent startup.
use super::*;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const STABILITY: Duration = Duration::from_secs(30);
#[derive(Default, Debug, Clone, Copy, Serialize, Deserialize)]
struct Saved {
    offsets: [i32; 2],
    gpu_oc_pending: bool,
}

#[derive(Default)]
enum Storage {
    #[default]
    Memory,
    #[cfg(windows)]
    User(Option<std::path::PathBuf>),
}

impl Storage {
    #[cfg(windows)]
    fn read(&self) -> std::io::Result<Saved> {
        match self {
            Self::Memory => Ok(Saved::default()),
            Self::User(dir) => {
                user_config::as_user(
                    dir.as_deref(),
                    "gpu_oc.json",
                    |path| match user_config::read(path, 4096)? {
                        Some(data) => serde_json::from_slice(&data).map_err(std::io::Error::other),
                        None => Ok(Saved::default()),
                    },
                )
            }
        }
    }
    fn save(&self, _value: Saved) -> Result<(), HalError> {
        #[cfg(windows)]
        if let Self::User(dir) = self {
            let bytes =
                serde_json::to_vec(&_value).map_err(|e| HalError::Backend(e.to_string()))?;
            user_config::as_user(dir.as_deref(), "gpu_oc.json", |path| {
                user_config::save(path, 4096, &bytes)
            })
            .map_err(|e| HalError::Backend(format!("GPU OC journal: {e}")))?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Guard {
    storage: Storage,
    saved: Saved,
    deadline: Option<Instant>,
    enabled: bool,
    paused: bool,
    suspended: bool,
    reset_due: bool,
    warning: Option<&'static str>,
}

impl Guard {
    #[cfg(windows)]
    pub(super) fn suspend(&mut self) {
        self.suspended = true;
        // Time spent asleep cannot prove stability.
        self.deadline = None;
    }

    fn save(&mut self, value: Saved) -> Result<(), HalError> {
        self.storage.save(value)?;
        self.saved = value;
        Ok(())
    }

    fn stable(&mut self, now: Instant) -> Result<(), HalError> {
        if self.deadline.is_some_and(|until| until <= now) {
            self.save(Saved {
                gpu_oc_pending: false,
                ..self.saved
            })?;
            self.deadline = None;
        }
        Ok(())
    }

    pub(super) fn snapshot(&self, mut state: Snapshot) -> Snapshot {
        if let Some(gpu) = state.advanced.gpu_oc.as_mut() {
            gpu.enabled = self.enabled;
            gpu.paused = self.enabled && self.paused;
            if gpu.asleep || self.suspended {
                gpu.invalidate_offsets();
            }
            let warning = if self.reset_due {
                Some("GPU 偏移尚未确认归零，待独显可用且无冲突后重试。")
            } else if let Some(warning) = self.warning {
                Some(warning)
            } else if !state.conflicts.as_ref().is_some_and(Vec::is_empty) {
                Some("无法排除联想控制服务冲突，已阻止超频。")
            } else if !gpu.ac_fit {
                Some("请连接符合要求的交流电源，GPU 超频已暂停。")
            } else if state.performance_mode == Some(PerformanceMode::Quiet) {
                Some("当前为安静模式，GPU 超频已暂停。")
            } else {
                None
            };
            if let Some(w) = warning {
                gpu.warning = Some(w.into());
            }
        }
        state
    }

    async fn zero<H: Hardware>(&mut self, hw: &mut H) -> Result<(), HalError> {
        self.reset_due = true;
        if hw.snapshot().advanced.gpu_oc.is_none() {
            self.reset_due = false;
            return Err(HalError::Unsupported);
        }
        hw.apply_advanced(AdvancedAction::ResetGpuOverclock).await?;
        self.reset_due = false;
        Ok(())
    }

    async fn set<H: Hardware>(&mut self, hw: &mut H, target: [i32; 2]) -> Result<(), HalError> {
        let state = hw.snapshot();
        let gpu = state
            .advanced
            .gpu_oc
            .as_ref()
            .ok_or(HalError::Unsupported)?;
        legion_hal::validate_gpu_offsets(gpu, target[0], target[1])?;
        if !state.conflicts.as_ref().is_some_and(Vec::is_empty) {
            return Err(HalError::Conflict);
        }
        if target == [0, 0] {
            self.enabled = false;
            self.deadline = None;
            self.zero(hw).await?;
            self.save(Saved::default())?;
        } else {
            self.save(Saved {
                offsets: target,
                gpu_oc_pending: true,
            })?;
            self.deadline = None;
            let result = hw
                .apply_advanced(AdvancedAction::SetGpuOcOffsets {
                    core_mhz: target[0],
                    mem_mhz: target[1],
                })
                .await;
            if let Err(error) = result {
                self.enabled = false;
                self.warning = Some("GPU 偏移写入或回读失败，已停止自动恢复。");
                if gpu.active || matches!(error, HalError::Backend(_) | HalError::GpuAsleep) {
                    let _ = self.zero(hw).await;
                }
                return Err(error);
            }
            self.deadline = Some(Instant::now() + STABILITY);
        }
        self.enabled = true;
        self.paused = false;
        self.warning = None;
        Ok(())
    }

    pub(super) async fn command<H: Hardware>(
        &mut self,
        hw: &mut H,
        command: &AdvancedAction,
    ) -> Result<(), HalError> {
        let off = matches!(command, AdvancedAction::SetGpuOverclock { enabled: false });
        if off || matches!(command, AdvancedAction::ResetGpuOverclock) {
            let keep_enabled = self.enabled && !off;
            self.enabled = false;
            self.paused = false;
            self.deadline = None;
            self.zero(hw).await?;
            self.warning = None;
            let offsets = if off { self.saved.offsets } else { [0, 0] };
            self.save(Saved {
                offsets,
                gpu_oc_pending: false,
            })?;
            self.enabled = keep_enabled;
            return Ok(());
        }
        if self.reset_due || self.suspended {
            return Err(HalError::Conflict);
        }
        hw.refresh_gpu_oc(true).await;
        let state = hw.snapshot();
        let gpu = state.advanced.gpu_oc.ok_or(HalError::Unsupported)?;
        if gpu.asleep {
            return Err(HalError::GpuAsleep);
        }
        if !gpu.ac_fit {
            return Err(HalError::RequiresAc);
        }
        if !gpu.mode_allowed {
            return Err(HalError::Unsupported);
        }
        let defaults = [gpu.core_default_oc_mhz, gpu.mem_default_oc_mhz];
        let target = match command {
            AdvancedAction::SetGpuOverclock { enabled: true }
                if self.saved.offsets != [0, 0] && (self.enabled || !self.saved.gpu_oc_pending) =>
            {
                self.saved.offsets
            }
            AdvancedAction::SetGpuOverclock { enabled: true }
            | AdvancedAction::ApplyGpuOcDefaults => defaults,
            // An explicit manual edit can take over a verified external offset.
            // A firmware flag or a read-only refresh alone never grants ownership.
            AdvancedAction::SetGpuOcOffsets { core_mhz, mem_mhz }
                if self.enabled || gpu.effective == Some(true) =>
            {
                [*core_mhz, *mem_mhz]
            }
            _ => return Err(HalError::Unsupported),
        };
        self.set(hw, target).await
    }

    pub(super) async fn reconcile<H: Hardware>(&mut self, hw: &mut H, resume: bool) {
        if resume {
            self.suspended = false;
        }
        if self.suspended {
            return;
        }
        if !self.enabled && !self.reset_due {
            return;
        }
        let state = hw.snapshot();
        let Some(gpu) = state.advanced.gpu_oc else {
            return;
        };
        let allowed = gpu.mode_allowed
            && gpu.ac_fit
            && !gpu.asleep
            && state.conflicts.as_ref().is_some_and(Vec::is_empty);
        if resume && (!allowed || self.saved.gpu_oc_pending) {
            self.enabled = false;
            self.reset_due = true;
            self.deadline = None;
            self.warning = Some("唤醒时未满足安全条件，请手动重新启用 GPU 超频。");
            if self.saved.gpu_oc_pending {
                let _ = self.save(Saved::default());
            }
        }
        if self.reset_due || !allowed {
            if !self.paused || self.reset_due {
                self.paused = self.enabled;
                if let Err(error) = self.zero(hw).await {
                    tracing::warn!(%error,"GPU OC safety reset deferred");
                }
            }
            return;
        }
        if self.saved.offsets == [0, 0] {
            self.paused = false;
        }
        if (self.paused || resume)
            && self.saved.offsets != [0, 0]
            && let Err(error) = self.set(hw, self.saved.offsets).await
        {
            self.enabled = false;
            self.warning = Some("GPU 超频恢复失败，请检查设置后手动启用。");
            tracing::warn!(%error,"GPU OC restore failed");
        }
    }
}

#[cfg(windows)]
impl<H: Hardware> LegionService<H> {
    pub async fn refresh_gpu_oc(&self) -> Snapshot {
        let mut controlled = self.hardware.lock().await;
        let (hw, _, guard) = &mut *controlled;
        hw.refresh_gpu_oc(true).await;
        self.publish(guard.snapshot(hw.snapshot()))
    }

    pub async fn initialize_gpu_oc(&self, mock_dir: Option<std::path::PathBuf>) {
        let mut controlled = self.hardware.lock().await;
        let (hw, _, guard) = &mut *controlled;
        if !hw.snapshot().mock {
            guard.storage = Storage::User(None);
        } else if mock_dir.is_some() {
            guard.storage = Storage::User(mock_dir);
        }
        let saved = guard.storage.read();
        let restore = hw.gpu_oc_restore_requested().await;
        match saved {
            Ok(value) if !value.gpu_oc_pending && !restore => guard.saved = value,
            Ok(_) => {
                guard.warning = Some("检测到上次 GPU 超频未稳定或固件要求恢复，已清除保存的偏移。");
                if let Err(error) = guard.save(Saved::default()) {
                    tracing::warn!(%error,"GPU OC journal reset failed");
                }
                if hw.snapshot().advanced.gpu_oc.is_some()
                    && let Err(error) = guard.zero(hw).await
                {
                    tracing::warn!(%error,"GPU OC startup reset deferred");
                }
            }
            Err(error) => {
                guard.warning = Some("无法读取 GPU 超频记录，已停止自动恢复。");
                tracing::warn!(%error,"GPU OC journal unavailable");
            }
        }
        self.publish(guard.snapshot(hw.snapshot()));
    }

    pub async fn watch_gpu_oc(&self) {
        loop {
            let (deadline, retry) = {
                let controlled = self.hardware.lock().await;
                let guard = &controlled.2;
                (guard.deadline, !guard.suspended && guard.reset_due)
            };
            let retry_at = retry.then(|| Instant::now() + Duration::from_secs(5));
            let deadline = deadline.into_iter().chain(retry_at).min();
            if let Some(until) = deadline {
                tokio::select! {
                    ()=self.gpu_changed.notified()=>continue,
                    ()=tokio::time::sleep_until(until)=>{}
                }
                let mut controlled = self.hardware.lock().await;
                let (hw, _, guard) = &mut *controlled;
                if guard.reset_due && !guard.suspended {
                    hw.refresh_gpu_oc(false).await;
                    if hw.snapshot().advanced.gpu_oc.is_some_and(|gpu| !gpu.asleep) {
                        guard.reconcile(hw, false).await;
                        self.publish(guard.snapshot(hw.snapshot()));
                    }
                }
                if let Err(error) = guard.stable(Instant::now()) {
                    tracing::warn!(%error,"GPU OC journal remains pending");
                    guard.deadline = Some(Instant::now() + STABILITY);
                }
            } else {
                self.gpu_changed.notified().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AdvancedAction::*;
    use legion_hal::MockHardware;

    const ON: AdvancedAction = SetGpuOverclock { enabled: true };
    const OFF: AdvancedAction = SetGpuOverclock { enabled: false };
    fn offsets(snapshot: Snapshot) -> [i32; 2] {
        let gpu = snapshot.advanced.gpu_oc.unwrap();
        [gpu.core_offset_mhz, gpu.mem_offset_mhz]
    }
    #[tokio::test]
    async fn external_offsets_do_not_enable_restore_and_can_be_edited_manually() {
        let mut hw = MockHardware::default();
        hw.apply_advanced(ApplyGpuOcDefaults).await.unwrap();
        let mut guard = Guard::default();
        let gpu = guard.snapshot(hw.snapshot()).advanced.gpu_oc.unwrap();
        assert!(!gpu.enabled && gpu.switch_checked());
        guard.reconcile(&mut hw, false).await;
        assert_eq!(offsets(hw.snapshot()), [100, 200]);
        assert_eq!(guard.saved.offsets, [0, 0]);
        guard
            .command(
                &mut hw,
                &SetGpuOcOffsets {
                    core_mhz: 60,
                    mem_mhz: 50,
                },
            )
            .await
            .unwrap();
        assert_eq!(guard.saved.offsets, [60, 50]);
        guard.command(&mut hw, &OFF).await.unwrap();
        let gpu = guard.snapshot(hw.snapshot()).advanced.gpu_oc.unwrap();
        assert!(!gpu.switch_checked() && !gpu.enabled);
    }
    #[tokio::test]
    async fn quiet_really_zeros_then_restores_only_the_manual_target() {
        let svc = LegionService::new(MockHardware::default());
        assert_eq!(offsets(svc.apply_advanced(ON).await.unwrap()), [100, 200]);
        for (core_mhz, mem_mhz) in [(250, 0), (0, 500), (1, 0), (0, -11), (i32::MIN, 0)] {
            assert!(matches!(
                svc.apply_advanced(SetGpuOcOffsets { core_mhz, mem_mhz })
                    .await,
                Err(HalError::InvalidValue)
            ));
        }
        svc.apply_advanced(SetGpuOcOffsets {
            core_mhz: -55,
            mem_mhz: 210,
        })
        .await
        .unwrap();
        let paused = svc
            .set_performance(PerformanceMode::Quiet)
            .await
            .unwrap()
            .advanced
            .gpu_oc
            .unwrap();
        assert!(paused.enabled && paused.paused && !paused.active && paused.warning.is_some());
        assert_eq!(offsets(svc.hardware.lock().await.0.snapshot()), [0, 0]);
        assert!(svc.apply_advanced(ON).await.is_err());
        assert_eq!(
            offsets(svc.apply_advanced(ActivateCustomMode).await.unwrap()),
            [-55, 210]
        );
        assert_eq!(offsets(svc.apply_advanced(OFF).await.unwrap()), [0, 0]);
        assert_eq!(offsets(svc.apply_advanced(ON).await.unwrap()), [-55, 210]);
        assert_eq!(
            offsets(svc.apply_advanced(ResetGpuOverclock).await.unwrap()),
            [0, 0]
        );
        assert!(!svc.snapshot().advanced.gpu_oc.unwrap().active);
        assert_eq!(
            offsets(svc.apply_advanced(ApplyGpuOcDefaults).await.unwrap()),
            [100, 200]
        );
        assert!(
            svc.apply(
                ControlOrigin::Pipeline,
                ControlAction::Device { command: ON }
            )
            .await
            .is_err()
        );
    }
    #[tokio::test]
    async fn battery_sleep_and_resume_never_bypass_the_guard() {
        let mut hw = MockHardware::default();
        let mut guard = Guard::default();
        guard.command(&mut hw, &ON).await.unwrap();
        hw.set_gpu_conditions(false, false);
        guard.reconcile(&mut hw, false).await;
        assert_eq!(offsets(hw.snapshot()), [0, 0]);
        assert!(matches!(
            guard.command(&mut hw, &ON).await,
            Err(HalError::RequiresAc)
        ));
        hw.set_gpu_conditions(true, false);
        guard.reconcile(&mut hw, false).await;
        assert_eq!(offsets(hw.snapshot()), [100, 200]);
        hw.set_gpu_conditions(true, true);
        assert!(matches!(
            guard.command(&mut hw, &ON).await,
            Err(HalError::GpuAsleep)
        ));
        guard.reconcile(&mut hw, true).await;
        assert!(guard.reset_due && !guard.enabled);
        hw.set_gpu_conditions(true, false);
        guard.reconcile(&mut hw, false).await;
        assert_eq!(offsets(hw.snapshot()), [0, 0]);
        assert!(!guard.reset_due && guard.warning.is_some());
        guard.command(&mut hw, &ON).await.unwrap();
        guard.reconcile(&mut hw, true).await;
        assert_eq!(offsets(hw.snapshot()), [0, 0]);
        guard.command(&mut hw, &ON).await.unwrap();
        guard.stable(guard.deadline.unwrap()).unwrap();
        hw.apply_advanced(ResetGpuOverclock).await.unwrap();
        guard.reconcile(&mut hw, true).await;
        assert_eq!(offsets(hw.snapshot()), [100, 200]);
    }
    #[cfg(windows)]
    #[tokio::test]
    async fn suspended_time_cannot_clear_pending_or_authorize_restore() {
        let mut hw = MockHardware::default();
        let mut guard = Guard::default();
        guard.command(&mut hw, &ON).await.unwrap();
        let deadline = guard.deadline.unwrap();
        guard.suspend();
        guard.stable(deadline + STABILITY).unwrap();
        assert!(guard.saved.gpu_oc_pending);
        guard.reconcile(&mut hw, true).await;
        assert!(!guard.enabled);
        assert_eq!(offsets(hw.snapshot()), [0, 0]);
    }

    #[tokio::test]
    async fn reset_requested_while_asleep_never_replays_previous_values() {
        let mut hw = MockHardware::default();
        let mut guard = Guard::default();
        guard.command(&mut hw, &ON).await.unwrap();
        hw.set_gpu_conditions(true, true);
        assert!(matches!(
            guard.command(&mut hw, &ResetGpuOverclock).await,
            Err(HalError::GpuAsleep)
        ));
        hw.set_gpu_conditions(true, false);
        guard.reconcile(&mut hw, false).await;
        guard.reconcile(&mut hw, false).await;
        assert_eq!(offsets(hw.snapshot()), [0, 0]);
        assert!(!guard.enabled);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn journal_survives_restart_and_expires_only_after_stability() {
        let dir = tempfile::tempdir().unwrap();
        let path = Some(dir.path().to_owned());
        let svc = LegionService::new(MockHardware::default());
        svc.initialize_gpu_oc(path.clone()).await;
        svc.apply_advanced(ON).await.unwrap();
        let storage = Storage::User(path.clone());
        assert!(storage.read().unwrap().gpu_oc_pending);
        let next = LegionService::new(MockHardware::default());
        next.initialize_gpu_oc(path.clone()).await;
        assert_eq!(storage.read().unwrap().offsets, [0, 0]);
        assert!(next.snapshot().advanced.gpu_oc.unwrap().warning.is_some());
        next.apply_advanced(ON).await.unwrap();
        next.apply_advanced(SetGpuOcOffsets {
            core_mhz: 50,
            mem_mhz: -100,
        })
        .await
        .unwrap();
        let guard = &mut next.hardware.lock().await.2;
        let until = guard.deadline.unwrap();
        guard.stable(until - Duration::from_millis(1)).unwrap();
        assert!(storage.read().unwrap().gpu_oc_pending);
        guard.stable(until).unwrap();
        assert!(!storage.read().unwrap().gpu_oc_pending);
        let restarted = LegionService::new(MockHardware::default());
        restarted.initialize_gpu_oc(path).await;
        assert_eq!(offsets(restarted.snapshot()), [0, 0]);
        assert_eq!(
            offsets(restarted.apply_advanced(ON).await.unwrap()),
            [50, -100]
        );
    }
    #[cfg(windows)]
    #[tokio::test]
    async fn failed_journal_write_blocks_nonzero_offsets() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("gpu_oc.json")).unwrap();
        let svc = LegionService::new(MockHardware::default());
        svc.initialize_gpu_oc(Some(dir.path().to_owned())).await;
        assert!(svc.apply_advanced(ON).await.is_err());
        assert_eq!(offsets(svc.hardware.lock().await.0.snapshot()), [0, 0]);
    }
}
