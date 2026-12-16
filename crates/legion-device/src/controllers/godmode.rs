use legion_common::{AdvancedAction, DEFAULT_FAN_TABLE, HalError, PowerLimit};
use legion_hal::backends::wmi::WmiHandle;

#[derive(Default)]
pub(crate) struct GodMode {
    requested: bool,
    verified_limits: Vec<(PowerLimit, u32)>,
}

impl GodMode {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn replay(&self, allowed: bool) -> Option<Vec<(PowerLimit, u32)>> {
        (allowed && self.requested).then(|| self.verified_limits.clone())
    }

    pub async fn apply(&mut self, wmi: &WmiHandle, action: AdvancedAction) -> Result<(), HalError> {
        match action {
            AdvancedAction::ActivateCustomMode => wmi.set_custom_mode().await?,
            AdvancedAction::PowerLimit { limit, watts } => {
                wmi.set_power_limit(limit, watts).await?;
                self.verified_limits
                    .retain(|&(existing, _)| existing != limit);
                self.verified_limits.push((limit, watts));
            }
            AdvancedAction::FanFullSpeed { enabled } => wmi.set_fan_full_speed(enabled).await?,
            AdvancedAction::FanTable { levels } => wmi.set_fan_table(levels).await?,
            AdvancedAction::ResetFanTable => wmi.set_fan_table(DEFAULT_FAN_TABLE).await?,
            _ => return Err(HalError::Unsupported),
        }
        self.requested = true;
        Ok(())
    }
}
