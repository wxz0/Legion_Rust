use std::time::Duration;

use legion_common::HalError;

pub(super) fn update<T: Copy + Eq>(
    target: T,
    read: impl Fn() -> Result<T, HalError>,
    write: impl Fn(T) -> Result<(), HalError>,
) -> Result<(), HalError> {
    let previous = read()?;
    if previous == target {
        return Ok(());
    }
    if super::power::power_status()?.ACLineStatus != 1 {
        return Err(HalError::RequiresAc);
    }
    change(previous, target, read, write)
}

fn change<T: Copy + Eq>(
    previous: T,
    target: T,
    read: impl Fn() -> Result<T, HalError>,
    write: impl Fn(T) -> Result<(), HalError>,
) -> Result<(), HalError> {
    let apply = |state| {
        write(state)?;
        for attempt in 0..10 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            if read()? == state {
                return Ok(());
            }
        }
        Err(HalError::Backend(
            "power setting readback did not match".into(),
        ))
    };
    if let Err(error) = apply(target) {
        // A failed IOCTL may have partially changed the setting. Reapply both commands if needed,
        // even if AC was unplugged after the transaction started.
        if read().ok() != Some(previous)
            && let Err(rollback) = apply(previous)
        {
            return Err(HalError::Backend(format!(
                "{error}; rollback failed: {rollback}"
            )));
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_partial_write_failure_restores_the_original_setting() {
        let state = Cell::new(0);
        let result = change(
            0,
            2,
            || Ok(state.get()),
            |setting| {
                if setting == 2 {
                    state.set(1);
                    Err(HalError::Backend("second command failed".into()))
                } else {
                    state.set(setting);
                    Ok(())
                }
            },
        );
        assert!(result.is_err());
        assert_eq!(state.get(), 0);
    }
}
