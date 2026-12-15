use super::*;
use legion_common::AlwaysOnUsbMode;

const ENERGY_SETTINGS: u32 = 0x8310_20e8;
const NIGHT_CHARGE: u32 = 0x8310_2150;

impl EnergyDriver {
    pub fn fn_lock(&self, inverted: bool) -> Result<bool, HalError> {
        self.dword_command(ENERGY_SETTINGS, 0x02, true)
            .map(|raw| decode_fn_lock(raw, inverted))
    }

    pub fn set_fn_lock(&self, enabled: bool, inverted: bool) -> Result<(), HalError> {
        super::super::power_setting::update(
            enabled,
            || self.fn_lock(inverted),
            |value| {
                self.dword_command(ENERGY_SETTINGS, fn_lock_command(value, inverted), false)
                    .map(|_| ())
            },
        )
    }

    pub fn always_on_usb(&self) -> Result<AlwaysOnUsbMode, HalError> {
        self.dword_command(ENERGY_SETTINGS, 0x02, true)
            .map(decode_usb)
    }

    pub fn night_charge(&self) -> Result<bool, HalError> {
        decode_night(self.dword_command(NIGHT_CHARGE, 0x11, true)?)
    }

    pub fn set_always_on_usb(&self, mode: AlwaysOnUsbMode) -> Result<(), HalError> {
        super::super::power_setting::update(
            mode,
            || self.always_on_usb(),
            |value| {
                for command in usb_commands(value) {
                    self.dword_command(ENERGY_SETTINGS, command, false)?;
                }
                Ok(())
            },
        )
    }

    pub fn set_night_charge(&self, enabled: bool) -> Result<(), HalError> {
        super::super::power_setting::update(
            enabled,
            || self.night_charge(),
            |value| {
                let command = 0x12 | if value { 1 << 31 } else { 0 };
                self.dword_command(NIGHT_CHARGE, command, false).map(|_| ())
            },
        )
    }
}

fn decode_fn_lock(raw: u32, inverted: bool) -> bool {
    (raw & (1 << 10) != 0) ^ inverted
}

fn fn_lock_command(enabled: bool, inverted: bool) -> u32 {
    if enabled ^ inverted { 0x0e } else { 0x0f }
}

fn decode_usb(raw: u32) -> AlwaysOnUsbMode {
    let flags = raw.swap_bytes();
    match (flags & (1 << 31) != 0, flags & (1 << 23) != 0) {
        (false, _) => AlwaysOnUsbMode::Off,
        (true, false) => AlwaysOnUsbMode::OnWhenSleeping,
        (true, true) => AlwaysOnUsbMode::OnAlways,
    }
}

fn usb_commands(mode: AlwaysOnUsbMode) -> [u32; 2] {
    match mode {
        AlwaysOnUsbMode::Off => [0x0b, 0x12],
        AlwaysOnUsbMode::OnWhenSleeping => [0x0a, 0x12],
        AlwaysOnUsbMode::OnAlways => [0x0a, 0x13],
    }
}

fn decode_night(flags: u32) -> Result<bool, HalError> {
    (flags & 1 != 0)
        .then_some(flags & 0x10 != 0)
        .ok_or(HalError::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use AlwaysOnUsbMode::*;

    #[test]
    fn usb_byte_order_and_two_command_sequences() {
        assert_eq!(decode_usb(0x0000_c248), Off);
        assert_eq!(decode_usb(0x80_00), Off);
        assert_eq!(decode_usb(0x0080), OnWhenSleeping);
        assert_eq!(decode_usb(0x8080), OnAlways);
        assert_eq!(usb_commands(Off), [0x0b, 0x12]);
        assert_eq!(usb_commands(OnWhenSleeping), [0x0a, 0x12]);
        assert_eq!(usb_commands(OnAlways), [0x0a, 0x13]);
    }

    #[test]
    fn night_charge_checks_support_independently_of_state() {
        assert!(matches!(decode_night(0x10), Err(HalError::Unsupported)));
        assert!(!decode_night(0x03).unwrap());
        assert!(decode_night(0x13).unwrap());
    }
}

#[cfg(test)]
mod fn_lock_tests {
    use super::*;

    #[test]
    fn fn_lock_uses_native_order_and_inverts_only_known_non_legion_families() {
        assert!(!decode_fn_lock(0x0000_c248, false));
        assert!(!decode_fn_lock(1 << 18, false));
        assert!(decode_fn_lock(1 << 10, false));
        assert!(!decode_fn_lock(1 << 10, true));
        assert!(decode_fn_lock(0, true));
        assert_eq!(fn_lock_command(true, false), 0x0e);
        assert_eq!(fn_lock_command(true, true), 0x0f);
        assert_eq!(fn_lock_command(false, false), 0x0f);
        assert_eq!(fn_lock_command(false, true), 0x0e);
    }
}
