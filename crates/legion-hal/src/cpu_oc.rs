use legion_common::{AdvancedAction, CpuOcParam, CpuOverclockState, HalError};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Write {
    Enable(bool),
    Param { mode: u8, tune_id: u32, raw: u32 },
}

pub(crate) fn encode(row: &CpuOcParam, value: u32) -> Result<u32, HalError> {
    if row.scale == 0
        || row.step == 0
        || !(row.min..=row.max).contains(&value)
        || !(value - row.min).is_multiple_of(row.step)
    {
        return Err(HalError::InvalidValue);
    }
    value.checked_mul(row.scale).ok_or(HalError::InvalidValue)
}

// Validate the entire batch before sending even the enable command. Keep the
// display order intact and preserve firmware enumeration order for equal ranks.
pub(crate) fn apply(
    state: &mut CpuOverclockState,
    action: AdvancedAction,
    mut send: impl FnMut(Write) -> Result<(), HalError>,
) -> Result<(), HalError> {
    if !state.supported
        || state.firmware_open != Some(true)
        || state.hardware_supported == Some(false)
        || state
            .firmware
            .as_ref()
            .is_some_and(|fw| !fw.support_confirmed())
        || !state.bios_oc_enabled
        || !state.mode_allowed
        || state.params.is_empty()
        || state.warning.is_some()
    {
        return Err(HalError::Unsupported);
    }
    if !state.ac_fit {
        return Err(HalError::RequiresAc);
    }
    let mut batch = Vec::new();
    let mut toggle = None;
    match action {
        AdvancedAction::SetCpuOverclock { enabled } if state.enabled == enabled => return Ok(()),
        AdvancedAction::SetCpuOcParam { tune_id, value } if state.enabled => {
            let index = state
                .params
                .iter()
                .position(|p| p.tune_id == tune_id)
                .ok_or(HalError::Unsupported)?;
            batch.push((index, value));
        }
        AdvancedAction::ApplyCpuOcDefaults if !state.enabled => return Err(HalError::Unsupported),
        AdvancedAction::SetCpuOverclock { .. }
        | AdvancedAction::ResetCpuOverclock
        | AdvancedAction::ApplyCpuOcDefaults => {
            let reset = matches!(
                action,
                AdvancedAction::ResetCpuOverclock
                    | AdvancedAction::SetCpuOverclock { enabled: false }
            );
            let enable = !reset;
            if state.enabled != enable {
                toggle = Some(enable);
            }
            for (index, row) in state.params.iter().enumerate() {
                batch.push((
                    index,
                    if reset {
                        row.default_value
                    } else {
                        row.oc_default
                    },
                ));
            }
            batch.sort_by_key(|&(index, _)| {
                let row = &state.params[index];
                if reset { row.noc_order } else { row.oc_order }
            });
        }
        _ => return Err(HalError::Unsupported),
    }
    let writes = batch
        .into_iter()
        .map(|(index, value)| {
            let row = &state.params[index];
            Ok((
                index,
                value,
                Write::Param {
                    mode: row.mode,
                    tune_id: row.tune_id,
                    raw: encode(row, value)?,
                },
            ))
        })
        .collect::<Result<Vec<_>, HalError>>()?;

    if toggle == Some(true) {
        send(Write::Enable(true))?;
        state.effective = None;
        state.enabled = true;
        state.reboot_required = true;
    }
    for (index, value, write) in writes {
        send(write)?;
        state.effective = None;
        state.params[index].value = value;
        state.reboot_required = true;
    }
    if toggle == Some(false) {
        send(Write::Enable(false))?;
        state.effective = None;
        state.enabled = false;
        state.reboot_required = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockOverclock;

    #[test]
    fn batch_uses_original_modes_scaled_values_and_independent_orders() {
        let mut state = MockOverclock::default().cpu;
        state.params[1].mode = 255;
        state.params[1].scale = 10;
        state.params[1].oc_order = 0;
        state.params[2].mode = 0;
        state.params[2].noc_order = 0;
        let mut calls = Vec::new();
        apply(
            &mut state,
            AdvancedAction::SetCpuOverclock { enabled: true },
            |w| {
                calls.push(w);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            calls,
            [
                Write::Enable(true),
                Write::Param {
                    mode: 255,
                    tune_id: 0x414d4402,
                    raw: 500
                },
                Write::Param {
                    mode: 17,
                    tune_id: 0x414d4401,
                    raw: 1
                },
                Write::Param {
                    mode: 0,
                    tune_id: 0x414d4403,
                    raw: 5
                },
            ]
        );
        assert!(state.reboot_required);
        calls.clear();
        apply(&mut state, AdvancedAction::ResetCpuOverclock, |w| {
            calls.push(w);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            calls[0],
            Write::Param {
                mode: 0,
                tune_id: 0x414d4403,
                raw: 0
            }
        );
        assert_eq!(calls.last(), Some(&Write::Enable(false)));
        assert!(!state.enabled);
    }

    #[test]
    fn invalid_batch_sends_nothing_and_partial_failure_tracks_successes() {
        let mut state = MockOverclock::default().cpu;
        state.params[2].oc_default = 21;
        let enable = AdvancedAction::SetCpuOverclock { enabled: true };
        assert!(apply(&mut state, enable.clone(), |_| panic!()).is_err());
        state.params[2].oc_default = 5;
        let mut sent = 0;
        assert!(
            apply(&mut state, enable, |_| {
                sent += 1;
                if sent == 3 {
                    Err(HalError::AccessDenied)
                } else {
                    Ok(())
                }
            })
            .is_err()
        );
        assert_eq!(sent, 3);
        assert!(state.enabled && state.reboot_required);
        assert_eq!(state.params[1].value, 0);
    }
}
