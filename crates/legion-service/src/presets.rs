use legion_common::{HalError, LimitState, PowerLimit, PowerSetting};

/// Plan write order so both the final and intermediate CPU limits are valid.
pub fn plan(
    current: &[LimitState],
    changes: &[PowerSetting],
) -> Result<Vec<(PowerSetting, PowerSetting)>, HalError> {
    if changes.is_empty() || changes.len() > PowerLimit::ALL.len() {
        return Err(HalError::InvalidValue);
    }
    let mut target = current.to_vec();
    let mut writes = Vec::with_capacity(changes.len());
    for (index, &requested) in changes.iter().enumerate() {
        if changes[..index]
            .iter()
            .any(|entry| entry.limit == requested.limit)
        {
            return Err(HalError::InvalidValue);
        }
        let setting = target
            .iter_mut()
            .find(|entry| entry.limit == requested.limit)
            .ok_or(HalError::Unsupported)?;
        if !setting.accepts(requested.watts) {
            return Err(HalError::InvalidValue);
        }
        let previous = PowerSetting {
            limit: requested.limit,
            watts: setting.watts,
        };
        if requested != previous {
            setting.watts = requested.watts;
            writes.push((requested, previous));
        }
    }
    for &(requested, _) in &writes {
        legion_hal::validate_power_limit(&target, requested.limit, requested.watts)?;
    }
    // Raise the upper bounds first; lower the lower bounds first.
    writes.sort_by_key(|(requested, previous)| match requested.limit {
        PowerLimit::CpuPeak if requested.watts > previous.watts => 0,
        PowerLimit::CpuPl2 if requested.watts > previous.watts => 1,
        PowerLimit::CpuPl1 => 2,
        PowerLimit::CpuPl2 => 3,
        PowerLimit::CpuPeak => 4,
        _ => 5,
    });
    Ok(writes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_both_cpu_limits_and_rejects_an_invalid_final_pair() {
        let current = [
            LimitState {
                limit: PowerLimit::CpuPl1,
                watts: 45,
                min_watts: 20,
                max_watts: 100,
                step_watts: 5,
                default_watts: 45,
                steps: Vec::new(),
                extreme_watts: None,
            },
            LimitState {
                limit: PowerLimit::CpuPl2,
                watts: 60,
                min_watts: 30,
                max_watts: 120,
                step_watts: 5,
                default_watts: 60,
                steps: Vec::new(),
                extreme_watts: None,
            },
        ];
        let setting = |limit, watts| PowerSetting { limit, watts };
        let up = plan(
            &current,
            &[
                setting(PowerLimit::CpuPl1, 85),
                setting(PowerLimit::CpuPl2, 95),
            ],
        )
        .unwrap();
        assert_eq!(up[0].0.limit, PowerLimit::CpuPl2);
        let down = plan(
            &current,
            &[
                setting(PowerLimit::CpuPl2, 35),
                setting(PowerLimit::CpuPl1, 30),
            ],
        )
        .unwrap();
        assert_eq!(down[0].0.limit, PowerLimit::CpuPl1);
        assert!(matches!(
            plan(&current, &[setting(PowerLimit::CpuPl1, 85)]),
            Err(HalError::InvalidValue)
        ));
    }
}
