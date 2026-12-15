use legion_common::HalError;
use std::{thread, time::Duration};

use super::EnergyDriver;

const KEYBOARD: u32 = 0x8310_2144;
const READ_CAPABILITY: u32 = 1;
const READ_STATUS: u32 = 2;
const WRITE_STATUS: u32 = 3;
const VALID: u32 = 1;

impl EnergyDriver {
    pub fn white_keyboard(&self) -> Result<(u8, u8), HalError> {
        let (guard, max_level) = self.keyboard_capability()?;
        Ok((self.keyboard_level(guard, max_level)?, max_level))
    }

    pub fn set_white_keyboard(&self, level: u8) -> Result<(), HalError> {
        let (guard, max_level) = self.keyboard_capability()?;
        if level > max_level {
            return Err(HalError::InvalidValue);
        }
        if self.keyboard_level(guard, max_level)? == level {
            return Ok(());
        }
        self.dword_command(
            KEYBOARD,
            guard | (u32::from(level) << 16) | WRITE_STATUS,
            false,
        )?;
        for attempt in 0..6 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(50));
            }
            if self.keyboard_level(guard, max_level)? == level {
                return Ok(());
            }
        }
        Err(HalError::Backend(
            "white keyboard brightness readback did not match".into(),
        ))
    }

    fn keyboard_capability(&self) -> Result<(u32, u8), HalError> {
        decode_capability(self.dword_command(KEYBOARD, READ_CAPABILITY, true)?)
    }

    fn keyboard_level(&self, guard: u32, max_level: u8) -> Result<u8, HalError> {
        decode_status(
            self.dword_command(KEYBOARD, guard | READ_STATUS, true)?,
            max_level,
        )
    }
}

fn decode_capability(value: u32) -> Result<(u32, u8), HalError> {
    let max_level = value >> 1;
    if value & VALID == 0 || !(1..=2).contains(&max_level) {
        return Err(HalError::Unsupported);
    }
    Ok(((value & !VALID) << 3, max_level as u8))
}

fn decode_status(value: u32, max_level: u8) -> Result<u8, HalError> {
    let level = ((value & 0xf) >> 1) as u8;
    if value & VALID == 0 || level > max_level {
        return Err(HalError::Backend(
            "invalid EnergyDrv keyboard brightness".into(),
        ));
    }
    Ok(level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_advertised_manual_levels_are_accepted() {
        assert_eq!(decode_capability(3).unwrap(), (0x10, 1));
        assert_eq!(decode_capability(5).unwrap(), (0x20, 2));
        for capability in [0, 1, 4, 7] {
            assert!(matches!(
                decode_capability(capability),
                Err(HalError::Unsupported)
            ));
        }
        assert_eq!(decode_status(1, 2).unwrap(), 0);
        assert_eq!(decode_status(3, 2).unwrap(), 1);
        assert_eq!(decode_status(5, 2).unwrap(), 2);
        assert!(decode_status(4, 2).is_err());
        assert!(decode_status(5, 1).is_err());
    }
}
