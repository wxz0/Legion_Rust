//! Only the P0 graphics and memory deltas are writable here. Keep all NVAPI
//! objects on the calling blocking thread and recheck power before every call.
use super::{Clocks, Gpu, NvApi, PowerState, function};
use legion_common::{GpuOverclockState, HalError};
use std::ffi::c_void;

const GET_PSTATES20: u32 = 0x6ff8_1213;
const SET_PSTATES20: u32 = 0x0f4d_ae6b;
const GET_RANGES: u32 = 0x64b4_3a6a;
const GET_MASK: u32 = 0x507b_4b59;
const GET_TABLE: u32 = 0x23f1_b133;
const SET_TABLE: u32 = 0x0733_e009;
type Call = unsafe extern "C" fn(Gpu, *mut c_void) -> i32;

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Clock {
    domain: u32,
    kind: u32,
    flags: u32,
    delta: i32,
    min: i32,
    max: i32,
    data: [u32; 5],
}
#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Pstate {
    id: u32,
    flags: u32,
    clocks: [Clock; 8],
    voltages: [[u32; 6]; 4],
}
#[repr(C)]
#[derive(Default)]
struct Pstates {
    version: u32,
    flags: u32,
    count: u32,
    clocks: u32,
    voltages: u32,
    states: [Pstate; 16],
    ov_count: u32,
    ov: [[u32; 6]; 4],
}
const _: () = assert!(size_of::<Pstates>() == 7416 && size_of::<Clock>() == 44);

impl Pstates {
    fn request(version: u32) -> Self {
        Self {
            version: (version << 16) | size_of::<Self>() as u32,
            ..Default::default()
        }
    }
    fn pair(&self) -> Option<[Clock; 2]> {
        let p0 = self
            .states
            .get(..self.count as usize)?
            .iter()
            .find(|s| s.id == 0)?;
        let clocks = p0.clocks.get(..self.clocks as usize)?;
        let select = |domain| {
            let mut iter = clocks.iter().filter(|c| c.domain == domain);
            let c = *iter.next()?;
            (iter.next().is_none() && c.min <= 0 && c.max >= 0 && c.min < c.max).then_some(c)
        };
        Some([select(0)?, select(4)?])
    }
    fn update(deltas: [i32; 2]) -> Self {
        let mut req = Self::request(2);
        req.count = 1;
        req.clocks = 2;
        req.states[0].clocks[0].delta = deltas[0];
        req.states[0].clocks[1].domain = 4;
        req.states[0].clocks[1].delta = deltas[1];
        req
    }
}

// ClockBoost private v1. The first 8 words following the version are
// the driver's 255-point mask. Preserve reserved data on read/modify/write.
type Mask = [u32; 0x182c / 4];
type Table = [u32; 0x2420 / 4];
type Ranges = [u32; 0x928 / 4];
fn versioned<const N: usize>() -> [u32; N] {
    let mut buf = [0; N];
    buf[0] = (1 << 16) | (N * 4) as u32;
    buf
}

fn points(mask: &Mask, table: &mut Table, write: Option<[i32; 2]>) -> Result<[i32; 2], HalError> {
    let mut offsets = [None; 2];
    for i in 0..255 {
        if mask[1 + i / 32] & (1 << (i % 32)) == 0 {
            continue;
        }
        let m = 17 + 6 * i;
        let t = 17 + 9 * i;
        if mask[m + 1] & 0xff != 1 || mask[m] != table[t] {
            return Err(HalError::Unsupported);
        }
        let domain = match mask[m] {
            0 => 0,
            1 => 1,
            _ => return Err(HalError::Unsupported),
        };
        let delta = table[t + 5] as i32;
        // Never flatten a user's custom V/F curve.
        if offsets[domain]
            .replace(delta)
            .is_some_and(|prev| prev != delta)
        {
            return Err(HalError::Conflict);
        }
        if let Some(pair) = write {
            table[t + 5] = pair[domain] as u32;
        }
    }
    Ok([
        offsets[0].ok_or(HalError::Unsupported)?,
        offsets[1].ok_or(HalError::Unsupported)?,
    ])
}

fn boost_ranges(data: &Ranges) -> Option<[Clock; 2]> {
    let (rows, _) = data[10..].as_chunks::<18>();
    if data[1] as usize > rows.len() {
        return None;
    }
    let mut result = [None; 2];
    for row in rows.iter().take(data[1] as usize) {
        let domain = match row[1] {
            0 => 0,
            1 => 1,
            _ => continue,
        };
        let (min, max) = (row[11] as i32, row[10] as i32);
        if min > 0 || max < 0 || min >= max || result[domain].is_some() {
            return None;
        }
        result[domain] = Some(Clock {
            min,
            max,
            ..Default::default()
        });
    }
    Some([result[0]?, result[1]?])
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Route {
    #[default]
    Pstates,
    Boost,
}

pub(crate) struct Session<'a> {
    pub api: &'a NvApi,
    pub gpu: Gpu,
    pub ready: &'a dyn Fn() -> bool,
}

fn memory_unit(memory: Clock, base: u32) -> Option<i32> {
    // Compare P0's nominal frequency or frequency range with the driver's
    // independent base clock. Do not guess from a large maximum alone.
    if base == 0 {
        return None;
    }
    let low = i64::from(memory.data[0]);
    let high = match memory.kind {
        0 => low,
        1 if memory.data[1] >= memory.data[0] => i64::from(memory.data[1]),
        _ => return None,
    };
    let base = i64::from(base);
    let mut candidates = [1, 2].into_iter().filter(|&factor| {
        let nominal = base * factor;
        [nominal, nominal + i64::from(memory.delta)]
            .into_iter()
            .any(|v| (low - 1000..=high + 1000).contains(&v))
    });
    let factor = candidates.next()?;
    candidates.next().is_none().then_some(factor as i32 * 1000)
}

fn boost_unit(clock: Clock, reference: Clock, unit: i32) -> Option<i32> {
    [1000, 2000].into_iter().find(|candidate| {
        let equal =
            |a: i32, b: i32| i64::from(a) * i64::from(unit) == i64::from(b) * i64::from(*candidate);
        equal(clock.min, reference.min) && equal(clock.max, reference.max)
    })
}

fn clamp(
    state: &mut GpuOverclockState,
    clocks: [Clock; 2],
    units: [i32; 2],
) -> Result<(), HalError> {
    let bound = |lo: &mut i32, hi: &mut i32, step: u32, default: &mut i32, c: Clock, unit: i32| {
        let step = step as i32;
        *lo = (*lo).max(c.min / unit) / step * step;
        *hi = (*hi).min(c.max / unit) / step * step;
        if *lo >= *hi {
            return Err(HalError::Unsupported);
        }
        *default = (*default).clamp(*lo, *hi);
        Ok(())
    };
    bound(
        &mut state.core_min_mhz,
        &mut state.core_max_mhz,
        state.core_step_mhz,
        &mut state.core_default_oc_mhz,
        clocks[0],
        units[0],
    )?;
    bound(
        &mut state.mem_min_mhz,
        &mut state.mem_max_mhz,
        state.mem_step_mhz,
        &mut state.mem_default_oc_mhz,
        clocks[1],
        units[1],
    )?;
    Ok(())
}

impl Session<'_> {
    fn check(&self) -> Result<(), HalError> {
        if !(self.ready)()
            || !matches!(
                self.api.power_state(self.gpu),
                Some(PowerState::Awake | PowerState::Idle)
            )
        {
            return Err(HalError::GpuAsleep);
        }
        Ok(())
    }
    fn call<T>(&self, id: u32, data: &mut T) -> Result<(), HalError> {
        self.check()?;
        // All six interfaces take (physical handle, versioned in/out buffer).
        // Only this module pairs IDs with the ABI-checked buffers above.
        let call: Call = unsafe { function(self.api.query, id) }.ok_or(HalError::Unsupported)?;
        let status = unsafe { call(self.gpu, (data as *mut T).cast()) };
        match status {
            0 => Ok(()),
            // Some drivers report a generic rejection of the private setter.
            // The caller verifies that neither delta changed before trying Boost.
            -1 if id == SET_PSTATES20 => Err(HalError::Unsupported),
            -3 | -9 | -104 => Err(HalError::Unsupported),
            -175 => Err(HalError::AccessDenied),
            _ => Err(HalError::Backend(format!(
                "NVAPI {id:#x} failed ({status})"
            ))),
        }
    }
    fn pstates(&self) -> Result<[Clock; 2], HalError> {
        let mut data = Pstates::request(3);
        if let Err(e) = self.call(GET_PSTATES20, &mut data) {
            if !matches!(e, HalError::Unsupported) {
                return Err(e);
            }
            data = Pstates::request(2);
            self.call(GET_PSTATES20, &mut data)?;
        }
        data.pair().ok_or(HalError::Unsupported)
    }
    fn units(&self, pair: [Clock; 2]) -> Result<[i32; 2], HalError> {
        self.check()?;
        let get = self.api.get_clocks.ok_or(HalError::Unsupported)?;
        let mut data = Clocks {
            version: (2 << 16) | size_of::<Clocks>() as u32,
            clock_type: 1,
            ..Default::default()
        };
        if unsafe { get(self.gpu, &mut data) } != 0 || data.domains[4].flags & 1 == 0 {
            return Err(HalError::Unsupported);
        }
        Ok([
            1000,
            memory_unit(pair[1], data.domains[4].value).ok_or(HalError::Unsupported)?,
        ])
    }
    fn table(&self, mask: &Mask) -> Result<Table, HalError> {
        let mut table: Table = versioned();
        table[1..9].copy_from_slice(&mask[1..9]);
        self.call(GET_TABLE, &mut table)?;
        if table[1..9] != mask[1..9] {
            return Err(HalError::Unsupported);
        }
        Ok(table)
    }
    fn boost(
        &self,
        pair: [Clock; 2],
        units: [i32; 2],
        target: Option<[i32; 2]>,
    ) -> Result<[i32; 2], HalError> {
        let mut ranges: Ranges = versioned();
        self.call(GET_RANGES, &mut ranges)?;
        let limits = boost_ranges(&ranges).ok_or(HalError::Unsupported)?;
        let mut raw = [0; 2];
        let mut factors = [0; 2];
        for i in 0..2 {
            let unit = boost_unit(limits[i], pair[i], units[i]).ok_or(HalError::Unsupported)?;
            factors[i] = unit;
            raw[i] = target.unwrap_or_default()[i] * unit;
            if !(limits[i].min..=limits[i].max).contains(&raw[i]) {
                return Err(HalError::InvalidValue);
            }
        }
        let mut mask: Mask = versioned();
        self.call(GET_MASK, &mut mask)?;
        let mut data = self.table(&mask)?;
        let current = points(&mask, &mut data, target.map(|_| raw))?;
        let Some(target) = target else {
            return Ok([current[0] / factors[0], current[1] / factors[1]]);
        };
        check_ac(target)?;
        self.call(SET_TABLE, &mut data)?;
        let after = self
            .table(&mask)
            .and_then(|mut table| points(&mask, &mut table, None));
        verify(raw, after.map_err(readback_failed)?)?;
        Ok(target)
    }
    pub fn probe(&self, state: &mut GpuOverclockState, route: Route) -> Result<(), HalError> {
        let pair = self.pstates()?;
        let units = self.units(pair)?;
        clamp(state, pair, units)?;
        let offsets = match route {
            Route::Pstates => [pair[0].delta / units[0], pair[1].delta / units[1]],
            Route::Boost => self.boost(pair, units, None)?,
        };
        [state.core_offset_mhz, state.mem_offset_mhz] = offsets;
        state.active = offsets != [0, 0];
        Ok(())
    }
    pub fn write(
        &self,
        state: &mut GpuOverclockState,
        route: &mut Route,
        target: [i32; 2],
    ) -> Result<(), HalError> {
        let pair = self.pstates()?;
        // Zero is invariant under memory clock scaling. A lost calibration
        // must never prevent removal of a P0 offset.
        let units = if target == [0, 0] && *route == Route::Pstates {
            [1000; 2]
        } else {
            self.units(pair)?
        };
        if target != [0, 0] {
            clamp(state, pair, units)?;
        }
        crate::validate_gpu_offsets(state, target[0], target[1])?;
        let raw = [target[0] * units[0], target[1] * units[1]];
        if *route == Route::Pstates {
            check_ac(target)?;
            match self.call(SET_PSTATES20, &mut Pstates::update(raw)) {
                Ok(()) => {
                    return verify(
                        raw,
                        self.pstates().map_err(readback_failed)?.map(|c| c.delta),
                    );
                }
                Err(HalError::Unsupported) => {
                    // A rejected setter must not leave a partial change before fallback.
                    verify(
                        pair.map(|c| c.delta),
                        self.pstates().map_err(readback_failed)?.map(|c| c.delta),
                    )?;
                }
                Err(error) => return Err(error),
            }
        }
        let units = if target == [0, 0] && *route == Route::Pstates {
            self.units(pair)?
        } else {
            units
        };
        *route = Route::Boost;
        self.boost(pair, units, Some(target)).map(|_| ())
    }
}
fn readback_failed(error: HalError) -> HalError {
    HalError::Backend(format!("GPU offset readback failed: {error}"))
}
fn check_ac(target: [i32; 2]) -> Result<(), HalError> {
    if target != [0, 0] && crate::backends::power::power_status()?.ACLineStatus != 1 {
        return Err(HalError::RequiresAc);
    }
    Ok(())
}
fn verify(expected: [i32; 2], actual: [i32; 2]) -> Result<(), HalError> {
    if expected == actual {
        Ok(())
    } else {
        Err(HalError::Backend("GPU offset readback mismatch".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pstate_write_is_p0_only_and_never_writes_voltage() {
        let data = Pstates::update([-100_000, 400_000]);
        assert_eq!(
            (data.count, data.clocks, data.voltages, data.ov_count),
            (1, 2, 0, 0)
        );
        assert_eq!(data.states[0].clocks[1].domain, 4);
        assert_eq!(data.states[0].clocks[0].delta, -100_000);
        assert!(verify([1, 2], [1, 3]).is_err());
    }
    #[test]
    fn calibration_requires_a_matching_clock_and_range() {
        let mut clock = Clock {
            min: -500000,
            max: 400000,
            ..Default::default()
        };
        clock.data[0] = 8000000;
        assert_eq!(memory_unit(clock, 8000000), Some(1000));
        assert_eq!(memory_unit(clock, 4000000), Some(2000));
        assert_eq!(memory_unit(clock, 7000000), None);
        let range = Clock {
            kind: 1,
            data: [7_800_000, 8_100_000, 0, 0, 0],
            ..clock
        };
        assert_eq!(memory_unit(range, 4_000_000), Some(2000));
        assert_eq!(
            memory_unit(
                Clock {
                    data: [3_000_000, 8_000_000, 0, 0, 0],
                    ..range
                },
                4_000_000
            ),
            None
        );
        let twice = Clock {
            min: -1000000,
            max: 800000,
            ..clock
        };
        assert_eq!(boost_unit(twice, clock, 1000), Some(2000));
        assert_eq!(
            boost_unit(
                Clock {
                    max: 810000,
                    ..twice
                },
                clock,
                1000
            ),
            None
        );
    }
    #[test]
    fn driver_limits_round_inward_to_the_firmware_grid() {
        let mut state = crate::MockOverclock::default().gpu;
        let core = Clock {
            min: -123_000,
            max: 98_000,
            ..Default::default()
        };
        let mem = Clock {
            min: -845_000,
            max: 355_000,
            ..Default::default()
        };
        clamp(&mut state, [core, mem], [1000, 2000]).unwrap();
        assert_eq!(
            (
                state.core_min_mhz,
                state.core_max_mhz,
                state.core_default_oc_mhz
            ),
            (-120, 95, 95)
        );
        assert_eq!(
            (
                state.mem_min_mhz,
                state.mem_max_mhz,
                state.mem_default_oc_mhz
            ),
            (-420, 170, 170)
        );
    }

    #[test]
    fn boost_modifies_only_confirmed_uniform_points() {
        let mut mask: Mask = versioned();
        let mut table: Table = versioned();
        mask[1] = 7;
        for i in 0..3 {
            mask[18 + i * 6] = 1;
        }
        mask[29] = 1;
        table[35] = 1;
        table[22] = 12;
        assert!(matches!(
            points(&mask, &mut table, Some([5, 10])),
            Err(HalError::Conflict)
        ));
        table[22] = 0;
        points(&mask, &mut table, Some([5, 10])).unwrap();
        assert_eq!(points(&mask, &mut table, None).unwrap(), [5, 10]);
        assert_eq!(table[49], 0);
    }
}
