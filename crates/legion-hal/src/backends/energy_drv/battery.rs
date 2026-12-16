use super::*;
use legion_common::BatteryHealth;

const BATTERY_INFORMATION: u32 = 0x8310_2138;

impl EnergyDriver {
    pub fn battery_information(&self) -> Option<BatteryHealth> {
        let power = power_status().ok()?;
        if power.BatteryFlag == u8::MAX || power.BatteryFlag & 0x80 != 0 {
            return None;
        }
        // Keep fields from one index together: don't combine identity fields from different packs.
        (0u32..=2)
            .filter_map(|index| {
                let mut output = [0u8; 84];
                let mut returned = 0;
                // The driver accepts an 84-byte buffer but may return fewer bytes (83 on 82WM).
                let success = unsafe {
                    DeviceIoControl(
                        self.0.as_raw_handle(),
                        BATTERY_INFORMATION,
                        (&raw const index).cast(),
                        4,
                        output.as_mut_ptr().cast(),
                        output.len() as u32,
                        &mut returned,
                        null_mut(),
                    )
                };
                (success != 0)
                    .then(|| output.get(..returned as usize).and_then(decode))
                    .flatten()
            })
            .max_by_key(|pack| {
                u8::from(pack.temp_deci_c.is_some())
                    + u8::from(pack.manufacture_date.is_some())
                    + u8::from(pack.first_use_date.is_some())
            })
    }
}

fn decode(bytes: &[u8]) -> Option<BatteryHealth> {
    let bytes = bytes.get(..20)?;
    let word = |i| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let temp = i32::from(word(14)) - 2732;
    let temp_deci_c = (-400..=1000).contains(&temp).then_some(temp as i16);
    let manufacture_date = dos_date(word(16));
    let first_use_date = dos_date(word(18));
    (temp_deci_c.is_some() || manufacture_date.is_some() || first_use_date.is_some()).then_some(
        BatteryHealth {
            temp_deci_c,
            manufacture_date,
            first_use_date,
            ..Default::default()
        },
    )
}

fn dos_date(raw: u16) -> Option<String> {
    let (year, month, day) = (1980 + (raw >> 9), (raw >> 5) & 15, raw & 31);
    if !(2018..=2035).contains(&year) {
        return None;
    }
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) => 29, // No century years within the accepted range.
        2 => 28,
        _ => return None,
    };
    (1..=days)
        .contains(&day)
        .then(|| format!("{year:04}-{month:02}-{day:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_83_byte_sample_and_validates_field_lengths() {
        let mut sample = [0; 83];
        sample[14..16].copy_from_slice(&2970u16.to_le_bytes());
        sample[16..18].copy_from_slice(&0x578bu16.to_le_bytes());
        sample[18..20].copy_from_slice(&0x58c4u16.to_le_bytes());
        let state = decode(&sample).unwrap();
        assert_eq!(state.temp_deci_c, Some(238));
        assert_eq!(state.manufacture_date.as_deref(), Some("2023-12-11"));
        assert_eq!(state.first_use_date.as_deref(), Some("2024-06-04"));
        assert!(decode(&sample[..19]).is_none());
        assert!(decode(&[0; 83]).is_none());
        assert!(decode(&[0xff; 83]).is_none());
    }

    #[test]
    fn rejects_invalid_calendar_dates() {
        assert_eq!(dos_date(0x585d).as_deref(), Some("2024-02-29"));
        for value in [0x565d, 0x5801, 0x58c0, 0x589f, 0x59e1, 0xffff] {
            assert!(dos_date(value).is_none(), "{value:#x}");
        }
    }
}
