use super::*;
use crate::backends::power_setting::update;
use legion_common::GraphicsMode;

const OVERDRIVE: u32 = 0x001a_0000;
const IGPU: u32 = 0x0001_0000;
const IGPU_CHANGE_STATUS: u32 = 0x000f_0000;

#[derive(Clone, Copy)]
pub enum OdBackend {
    Capability,
    GameZone,
}

impl WmiHandle {
    pub async fn overdrive(&self, backend: OdBackend) -> Result<bool, HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let control = od_control(wmi, backend)?;
            checked_bool(control.read(wmi)?)
        })
        .await
    }

    pub async fn set_overdrive(&self, backend: OdBackend, enabled: bool) -> Result<bool, HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let control = od_control(wmi, backend)?;
            update(
                enabled,
                || checked_bool(control.read(wmi)?),
                |state| control.write(wmi, state.into()),
            )?;
            Ok(enabled)
        })
        .await
    }

    pub async fn graphics_modes(&self) -> Result<(GraphicsMode, Vec<GraphicsMode>), HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let graphics = Builder::query(wmi)?;
            let (state, _) = graphics.read(wmi)?;
            let mut supported = vec![GraphicsMode::Hybrid, GraphicsMode::Discrete];
            if graphics.igpu.is_some() {
                supported.extend([GraphicsMode::HybridIGpuOnly, GraphicsMode::HybridAuto]);
            }
            Ok((state, supported))
        })
        .await
    }

    pub async fn set_graphics_mode(&self, mode: GraphicsMode) -> Result<bool, HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let graphics = Builder::query(wmi)?;
            let (before, previous_igpu) = graphics.read(wmi)?;
            let (discrete, desired_igpu) = unpack(mode);
            let (was_discrete, _) = unpack(before);
            if before == mode {
                return Ok(false);
            }
            if mode.is_extended() && graphics.igpu.is_none() {
                return Err(HalError::Unsupported);
            }
            // Don't put the MUX into dGPU-only with a stale iGPU-only request.
            // Return to ordinary Hybrid first; also avoids touching both features in this transaction.
            if was_discrete != discrete && (desired_igpu != 0 || previous_igpu != 0) {
                return Err(HalError::Conflict);
            }
            if was_discrete != discrete {
                update(
                    discrete,
                    || graphics.gsync(wmi),
                    |state| game_write(wmi, &graphics.game, "SetGSyncStatus", "Data", state.into()),
                )?;
                return Ok(true);
            }
            let igpu = graphics.igpu.as_ref().ok_or(HalError::Unsupported)?;
            if desired_igpu == 1 {
                super::super::gpu::ensure_eject_safe()?;
            }
            update(
                desired_igpu,
                || igpu.read(wmi),
                |value| {
                    igpu.write(wmi, value)?;
                    if let Control::Capability(object, _) = igpu
                        && read_capability(wmi, object, IGPU_CHANGE_STATUS)? == 0
                    {
                        return Err(HalError::Conflict);
                    }
                    if value == 1 || previous_igpu == 1 || desired_igpu == 1 {
                        if value == 1 {
                            super::super::gpu::ensure_eject_safe()?;
                        }
                        // As with LLT's GameZone notification, 0 ejects and 1 re-enables the dGPU.
                        let status = u32::from(value != 1);
                        game_write(wmi, &graphics.game, "NotifyDGPUStatus", "status", status)
                            .map_err(|error| match error {
                                HalError::Backend(_) => HalError::Conflict,
                                other => other,
                            })?;
                    }
                    Ok(())
                },
            )?;
            Ok(false)
        })
        .await
    }
}

enum Control {
    Capability(String, u32),
    GameZone(String, &'static str, &'static str, &'static str),
}

impl Control {
    fn read(&self, wmi: &WMIConnection) -> Result<u32, HalError> {
        match self {
            Self::Capability(object, id) => read_capability(wmi, object, *id),
            Self::GameZone(object, get, _, _) => game_read(wmi, object, get),
        }
    }

    fn write(&self, wmi: &WMIConnection, value: u32) -> Result<(), HalError> {
        match self {
            Self::Capability(object, id) => {
                let method = "SetFeatureValue";
                let out = call_method(
                    wmi,
                    object,
                    OTHER_METHOD,
                    method,
                    [("IDs", Variant::UI4(*id)), ("value", Variant::UI4(value))],
                )?;
                verify_return_code(out.as_ref(), method)
            }
            Self::GameZone(object, _, set, arg) => game_write(wmi, object, set, arg, value),
        }
    }
}

fn od_control(wmi: &WMIConnection, backend: OdBackend) -> Result<Control, HalError> {
    match backend {
        OdBackend::Capability => {
            if !advertises(wmi, OVERDRIVE)? {
                return Err(HalError::Unsupported);
            }
            Ok(Control::Capability(
                path::<OtherMethod>(wmi, OTHER_METHOD)?,
                OVERDRIVE,
            ))
        }
        OdBackend::GameZone => {
            let game = path::<GameZone>(wmi, GAME_ZONE)?;
            if game_read(wmi, &game, "IsSupportOD")? == 0 {
                return Err(HalError::Unsupported);
            }
            Ok(Control::GameZone(
                game,
                "GetODStatus",
                "SetODStatus",
                "Data",
            ))
        }
    }
}

fn advertises(wmi: &WMIConnection, id: u32) -> Result<bool, HalError> {
    #[derive(Deserialize)]
    struct Capability {
        #[serde(rename = "IDs")]
        id: u32,
    }
    let capabilities: Vec<Capability> = wmi
        .raw_query("SELECT IDs FROM LENOVO_CAPABILITY_DATA_00")
        .map_err(wmi_error)?;
    Ok(capabilities.iter().any(|row| row.id == id))
}

struct Builder {
    game: String,
    igpu: Option<Control>,
}
impl Builder {
    fn query(wmi: &WMIConnection) -> Result<Self, HalError> {
        let game = path::<GameZone>(wmi, GAME_ZONE)?;
        if game_read(wmi, &game, "IsSupportGSync")? == 0 {
            return Err(HalError::Unsupported);
        }
        let igpu = path::<OtherMethod>(wmi, OTHER_METHOD)
            .ok()
            .filter(|object| {
                advertises(wmi, IGPU).unwrap_or(false)
                    && read_capability(wmi, object, IGPU).is_ok_and(|v| v <= 2)
                    && read_capability(wmi, object, IGPU_CHANGE_STATUS).is_ok()
            })
            .map(|object| Control::Capability(object, IGPU))
            .or_else(|| {
                (game_read(wmi, &game, "IsSupportIGPUMode").is_ok_and(|support| support != 0)
                    && game_read(wmi, &game, "GetIGPUModeStatus").is_ok_and(|v| v <= 2))
                .then(|| {
                    Control::GameZone(
                        game.clone(),
                        "GetIGPUModeStatus",
                        "SetIGPUModeStatus",
                        "mode",
                    )
                })
            });
        Ok(Self { game, igpu })
    }
    fn gsync(&self, wmi: &WMIConnection) -> Result<bool, HalError> {
        checked_bool(game_read(wmi, &self.game, "GetGSyncStatus")?)
    }
    fn read(&self, wmi: &WMIConnection) -> Result<(GraphicsMode, u32), HalError> {
        let igpu = self
            .igpu
            .as_ref()
            .map_or(Ok(0), |control| control.read(wmi))?;
        Ok((pack(self.gsync(wmi)?, igpu)?, igpu))
    }
}

fn game_read(wmi: &WMIConnection, object: &str, method: &str) -> Result<u32, HalError> {
    let out = wmi
        .exec_method(object, method, None)
        .map_err(wmi_error)?
        .ok_or(HalError::Unsupported)?;
    verify_return_code(Some(&out), method)?;
    read_number(&out, "Data")
}
fn game_write(
    wmi: &WMIConnection,
    object: &str,
    method: &str,
    key: &'static str,
    value: u32,
) -> Result<(), HalError> {
    let out = call_method(wmi, object, GAME_ZONE, method, [(key, Variant::UI4(value))])?;
    verify_return_code(out.as_ref(), method)
}
fn checked_bool(value: u32) -> Result<bool, HalError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(HalError::Unsupported),
    }
}
fn pack(discrete: bool, igpu: u32) -> Result<GraphicsMode, HalError> {
    use GraphicsMode::*;
    match (discrete, igpu) {
        (true, 0..=2) => Ok(Discrete),
        (false, 0) => Ok(Hybrid),
        (false, 1) => Ok(HybridIGpuOnly),
        (false, 2) => Ok(HybridAuto),
        _ => Err(HalError::Unsupported),
    }
}
fn unpack(mode: GraphicsMode) -> (bool, u32) {
    use GraphicsMode::*;
    match mode {
        Hybrid => (false, 0),
        Discrete => (true, 0),
        HybridIGpuOnly => (false, 1),
        HybridAuto => (false, 2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn graphics_modes_round_trip_and_reject_unknown_firmware_values() {
        for mode in [
            GraphicsMode::Hybrid,
            GraphicsMode::Discrete,
            GraphicsMode::HybridIGpuOnly,
            GraphicsMode::HybridAuto,
        ] {
            let (mux, submode) = unpack(mode);
            assert_eq!(pack(mux, submode).unwrap(), mode);
        }
        assert!(pack(false, 3).is_err());
    }
}
