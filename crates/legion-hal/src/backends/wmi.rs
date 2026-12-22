use std::{cell::OnceCell, future::pending, pin::Pin, thread, time::Duration};

use futures_util::{Stream, StreamExt};
use legion_common::{DriverStatus, HalError, HardwareEvent, PerformanceMode};
use serde::{Deserialize, de::DeserializeOwned};
use tokio::sync::{broadcast, mpsc, oneshot};
use windows_sys::Win32::System::Com::{
    COINIT_MULTITHREADED, CoFreeUnusedLibraries, CoInitializeEx, CoUninitialize,
};
use wmi::{IWbemClassWrapper, Variant, WMIConnection, WMIError};

mod cpu_oc;
mod flip_to_start;
pub(crate) mod gpu_oc;
mod graphics;
pub use graphics::OdBackend;
mod instant_boot;
mod keyboard;
mod peripheral_locks;
pub use peripheral_locks::GameZoneLock;
mod screen;
mod tuning;

const GAME_ZONE: &str = "LENOVO_GAMEZONE_DATA";
const OTHER_METHOD: &str = "LENOVO_OTHER_METHOD";
const MOTHERBOARD_TEMPERATURE: u32 = 0x0501_0000;
const CPU_TEMPERATURE: u32 = 0x0504_0000;
const FAN_1_RPM: u32 = 0x0403_0001;
const FAN_2_RPM: u32 = 0x0403_0002;
const SUPPORTED_POWER_MODES: u32 = 0x0007_0000;

type Job = Box<dyn FnOnce(&Context) + Send>;

#[derive(Clone)]
pub struct WmiHandle {
    jobs: mpsc::Sender<Job>,
    events: broadcast::Sender<HardwareEvent>,
}

#[derive(Default)]
pub struct ThermalReadings {
    pub cpu_celsius: Option<i32>,
    pub motherboard_celsius: Option<i32>,
    pub fan1_rpm: Option<u32>,
    pub fan2_rpm: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ComputerIdentity {
    pub manufacturer: String,
    pub model: Option<String>,
    pub system_family: Option<String>,
    #[serde(skip)]
    pub bios_version: Option<String>,
}

pub struct FirmwareProbe {
    pub health: DriverStatus,
    pub feature_mask: Option<u32>,
    pub capabilities: Vec<u32>,
    pub feature_mask_cached: bool,
    pub power_mode_mask: Option<u32>,
    pub smart_fan: bool,
    pub mode: Option<PerformanceMode>,
}

impl Default for FirmwareProbe {
    fn default() -> Self {
        Self {
            health: DriverStatus::Unavailable,
            feature_mask: None,
            capabilities: Vec::new(),
            feature_mask_cached: false,
            power_mode_mask: None,
            smart_fan: false,
            mode: None,
        }
    }
}

impl WmiHandle {
    pub async fn start() -> Result<Self, HalError> {
        let (sender, mut jobs) = mpsc::channel::<Job>(16);
        let (events, _) = broadcast::channel(16);
        let emit = events.clone();
        let (ready, startup) = oneshot::channel();
        thread::Builder::new()
            .name("legion-wmi".into())
            .spawn(move || {
                let apartment = ComApartment::enter();
                if ready
                    .send(apartment.as_ref().map(|_| ()).map_err(Clone::clone))
                    .is_err()
                {
                    return;
                }
                let Ok(_apartment) = apartment else { return };
                let context = Context {
                    cim: WMIConnection::new().map_err(wmi_error),
                    lenovo: WMIConnection::with_namespace_path(r"ROOT\WMI").map_err(wmi_error),
                    sensor_path: OnceCell::new(),
                };
                pump(context, &mut jobs, emit);
            })
            .map_err(|error| HalError::Backend(error.to_string()))?;
        startup.await.map_err(|_| worker_stopped())??;
        Ok(Self {
            jobs: sender,
            events,
        })
    }

    pub fn events(&self) -> broadcast::Receiver<HardwareEvent> {
        self.events.subscribe()
    }

    pub fn event_sender(&self) -> broadcast::Sender<HardwareEvent> {
        self.events.clone()
    }

    pub async fn free_unused_com(&self) {
        let _ = self
            .run(|_context| {
                // Safe: executes on the COM-initialized `legion-wmi` MTA thread.
                unsafe { CoFreeUnusedLibraries() };
                Ok(())
            })
            .await;
    }

    pub async fn thermal_readings(&self) -> ThermalReadings {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let path = context
                .sensor_path
                .get_or_init(|| path::<OtherMethod>(wmi, OTHER_METHOD).ok())
                .as_deref()
                .ok_or(HalError::Unsupported)?;
            let read = |id| read_capability(wmi, path, id).ok();
            Ok(ThermalReadings {
                cpu_celsius: read(CPU_TEMPERATURE)
                    .filter(|temp| (1..=125).contains(temp))
                    .map(|temp| temp as i32),
                motherboard_celsius: read(MOTHERBOARD_TEMPERATURE)
                    .and_then(|value| i32::try_from(value).ok())
                    .filter(|value| (1..=120).contains(value)),
                fan1_rpm: read(FAN_1_RPM).filter(|rpm| *rpm <= 20_000),
                fan2_rpm: read(FAN_2_RPM).filter(|rpm| *rpm <= 20_000),
            })
        })
        .await
        .unwrap_or_default()
    }

    pub async fn identify(&self) -> Result<ComputerIdentity, HalError> {
        self.run(|context| {
            let cim = context.cim.as_ref().map_err(Clone::clone)?;
            let mut identity: ComputerIdentity = single(
                cim,
                "SELECT Manufacturer, Model, SystemFamily FROM Win32_ComputerSystem",
            )?;
            #[derive(Deserialize)]
            struct Bios {
                #[serde(rename = "SMBIOSBIOSVersion")]
                version: String,
            }
            identity.bios_version = single::<Bios>(cim, "SELECT SMBIOSBIOSVersion FROM Win32_BIOS")
                .ok()
                .map(|bios| bios.version);
            Ok(identity)
        })
        .await
    }

    pub async fn probe(
        &self,
        cached_feature_mask: Option<u32>,
        cached_capabilities: Vec<u32>,
    ) -> Result<FirmwareProbe, HalError> {
        self.run(move |context| {
            let lenovo = context.lenovo.as_ref().map_err(Clone::clone)?;
            let game_zone = path::<GameZone>(lenovo, GAME_ZONE);
            let other = path::<OtherMethod>(lenovo, OTHER_METHOD);
            let health = match (&game_zone, &other) {
                (Ok(_), _) | (_, Ok(_)) => DriverStatus::Ready,
                (Err(HalError::AccessDenied), _) | (_, Err(HalError::AccessDenied)) => {
                    DriverStatus::AccessDenied
                }
                (Err(HalError::Unsupported), Err(HalError::Unsupported)) => {
                    DriverStatus::Unavailable
                }
                _ => DriverStatus::Failed,
            };
            let mut probe = FirmwareProbe {
                health,
                ..FirmwareProbe::default()
            };
            if let Ok(path) = game_zone {
                probe.smart_fan =
                    read_game_zone(lenovo, &path, "IsSupportSmartFan").is_ok_and(|value| value > 0);
                probe.mode = read_game_zone(lenovo, &path, "GetSmartFanMode")
                    .ok()
                    .and_then(decode_mode);
            }
            #[derive(Deserialize)]
            struct Capability {
                #[serde(rename = "IDs")]
                id: u32,
            }
            probe.capabilities = cached_capabilities;
            if probe.capabilities.is_empty() {
                if let Ok(rows) =
                    lenovo.raw_query::<Capability>("SELECT * FROM LENOVO_CAPABILITY_DATA_00")
                {
                    probe.capabilities = rows.into_iter().map(|row| row.id).collect();
                    probe.capabilities.sort_unstable();
                    probe.capabilities.dedup();
                }
            } else {
                probe.feature_mask_cached = true;
            }
            if let Ok(path) = other {
                #[derive(Deserialize)]
                struct Flags {
                    #[serde(rename = "Status")]
                    status: u32,
                }
                if probe.capabilities.is_empty() {
                    probe.feature_mask_cached = cached_feature_mask.is_some();
                    probe.feature_mask = cached_feature_mask.or_else(|| {
                        lenovo
                            .exec_instance_method::<OtherMethod, Flags>(
                                &path,
                                "Get_Legion_Device_Support_Feature",
                                (),
                            )
                            .ok()
                            .map(|flags| flags.status)
                    });
                }
                probe.power_mode_mask = read_capability(lenovo, &path, SUPPORTED_POWER_MODES).ok();
            }
            Ok(probe)
        })
        .await
    }

    pub async fn tuning_conflicts(&self) -> Result<Vec<String>, HalError> {
        self.conflicts().await
    }

    pub async fn conflicts(&self) -> Result<Vec<String>, HalError> {
        let filter = super::conflicts::blocking_services()
            .map(|name| format!("Name = '{name}'"))
            .collect::<Vec<_>>()
            .join(" OR ");
        self.conflicts_matching(format!(
            "SELECT Name FROM Win32_Service WHERE State <> 'Stopped' AND ({filter})"
        ))
        .await
    }

    async fn conflicts_matching(&self, query: String) -> Result<Vec<String>, HalError> {
        self.run(move |context| {
            #[derive(Deserialize)]
            struct Service {
                #[serde(rename = "Name")]
                name: String,
            }
            let cim = context.cim.as_ref().map_err(Clone::clone)?;
            let services: Vec<Service> = cim.raw_query(&query).map_err(wmi_error)?;
            let mut names: Vec<String> = services.into_iter().map(|service| service.name).collect();
            names.sort_unstable();
            Ok(names)
        })
        .await
    }

    pub async fn performance(&self) -> Result<Option<PerformanceMode>, HalError> {
        self.run(|context| {
            let lenovo = context.lenovo.as_ref().map_err(Clone::clone)?;
            let path = path::<GameZone>(lenovo, GAME_ZONE)?;
            read_game_zone(lenovo, &path, "GetSmartFanMode").map(decode_mode)
        })
        .await
    }

    pub async fn set_performance(&self, mode: PerformanceMode) -> Result<(), HalError> {
        self.run(move |context| {
            let lenovo = context.lenovo.as_ref().map_err(Clone::clone)?;
            let path = path::<GameZone>(lenovo, GAME_ZONE)?;
            let data = match mode {
                PerformanceMode::Quiet => 1,
                PerformanceMode::Balanced => 2,
                PerformanceMode::Performance => 3,
            };
            let current = read_game_zone(lenovo, &path, "GetSmartFanMode")?;
            if current == data {
                return Ok(());
            }
            write_game_zone(lenovo, &path, data)?;
            for _ in 0..10 {
                if read_game_zone(lenovo, &path, "GetSmartFanMode")? == data {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(HalError::Backend(
                "performance mode readback did not match".into(),
            ))
        })
        .await
    }

    async fn run<T: Send + 'static>(
        &self,
        action: impl FnOnce(&Context) -> Result<T, HalError> + Send + 'static,
    ) -> Result<T, HalError> {
        let (reply, result) = oneshot::channel();
        self.jobs
            .send(Box::new(move |context| {
                if !reply.is_closed() {
                    let _ = reply.send(action(context));
                }
            }))
            .await
            .map_err(|_| worker_stopped())?;
        result.await.map_err(|_| worker_stopped())?
    }
}

struct Context {
    cim: Result<WMIConnection, HalError>,
    lenovo: Result<WMIConnection, HalError>,
    sensor_path: OnceCell<Option<String>>,
}

#[derive(Deserialize)]
struct PowerEvent {
    #[serde(rename = "EventType")]
    kind: u16,
}

#[derive(Deserialize)]
struct ThermalEvent {
    #[serde(rename = "mode")]
    _mode: u32,
}

#[derive(Deserialize)]
struct WinLockEvent {
    #[serde(rename = "KeyLockState")]
    _state: u32,
}

#[derive(Deserialize)]
struct UtilityKeyEvent {
    #[serde(rename = "PressTypeDataVal", default)]
    key: Option<Variant>,
}

impl UtilityKeyEvent {
    fn key_code(&self) -> Option<u32> {
        match self.key.as_ref()? {
            Variant::UI4(value) => Some(*value),
            Variant::UI2(value) => Some(u32::from(*value)),
            Variant::UI1(value) => Some(u32::from(*value)),
            Variant::I4(value) => u32::try_from(*value).ok(),
            Variant::I2(value) => u32::try_from(*value).ok(),
            _ => None,
        }
    }
}

type Notification<'a, T> = Pin<Box<dyn Stream<Item = Result<T, WMIError>> + 'a>>;

fn notification<'a, T: DeserializeOwned + 'a>(
    connection: &'a Result<WMIConnection, HalError>,
    query: &'static str,
) -> Option<Notification<'a, T>> {
    let connection = connection.as_ref().ok()?;
    match connection.async_raw_notification(query) {
        Ok(stream) => Some(Box::pin(stream)),
        Err(error) => {
            tracing::debug!(%error, %query, "WMI notification unavailable");
            None
        }
    }
}

async fn next_notification<T>(stream: &mut Option<Notification<'_, T>>) -> Option<T> {
    match stream {
        Some(active) => match active.next().await {
            Some(Ok(event)) => Some(event),
            Some(Err(error)) => {
                tracing::debug!(%error, "ignoring WMI notification error");
                None
            }
            None => {
                *stream = None;
                None
            }
        },
        None => pending().await,
    }
}

fn pump(context: Context, jobs: &mut mpsc::Receiver<Job>, emit: broadcast::Sender<HardwareEvent>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() else {
        return;
    };
    runtime.block_on(async {
        let mut power = notification::<PowerEvent>(&context.cim, "SELECT * FROM Win32_PowerManagementEvent");
        let mut thermal = notification::<ThermalEvent>(&context.lenovo, "SELECT * FROM LENOVO_GAMEZONE_THERMAL_MODE_EVENT");
        let mut win_lock = notification::<WinLockEvent>(&context.lenovo, "SELECT * FROM LENOVO_GAMEZONE_KEYLOCK_STATUS_EVENT");
        let mut utility_key = notification::<UtilityKeyEvent>(&context.lenovo, "SELECT * FROM LENOVO_UTILITY_EVENT");
        loop {
            let event = tokio::select! {
                job = jobs.recv() => {
                    let Some(job) = job else { return };
                    job(&context);
                    None
                }
                power = next_notification(&mut power) => power.and_then(|event| match event.kind {
                    4 => Some(HardwareEvent::Suspend),
                    7 | 18 => Some(HardwareEvent::Resume),
                    10 => Some(HardwareEvent::PowerSourceChanged),
                    _ => None,
                }),
                event = next_notification(&mut thermal) => event.map(|_| HardwareEvent::ThermalModeChanged),
                event = next_notification(&mut win_lock) => event.map(|_| HardwareEvent::PeripheralLocksChanged),
                event = next_notification(&mut utility_key) => event.and_then(|event| {
                    let code = event.key_code()?;
                    tracing::debug!(code, "received LENOVO_UTILITY_EVENT");
                    decode_utility_key(code)
                }),
            };
            if let Some(event) = event {
                let _ = emit.send(event);
            }
        }
    });
}

struct ComApartment;

impl ComApartment {
    fn enter() -> Result<Self, HalError> {
        // The actor's thread owns the apartment and releases it after all WMI proxies.
        let result = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
        if result < 0 {
            return Err(HalError::Backend(format!(
                "CoInitializeEx failed: {result:#X}"
            )));
        }
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // This guard is created and dropped on the actor's thread.
        unsafe { CoUninitialize() };
    }
}

#[derive(Deserialize)]
#[serde(rename = "LENOVO_GAMEZONE_DATA")]
struct GameZone {
    #[serde(rename = "__Path")]
    path: String,
}

#[derive(Deserialize)]
#[serde(rename = "LENOVO_OTHER_METHOD")]
struct OtherMethod {
    #[serde(rename = "__Path")]
    path: String,
}

impl From<GameZone> for String {
    fn from(value: GameZone) -> Self {
        value.path
    }
}

impl From<OtherMethod> for String {
    fn from(value: OtherMethod) -> Self {
        value.path
    }
}

#[derive(Deserialize)]
struct FanData {
    #[serde(rename = "Data")]
    data: u32,
}

fn single<T: DeserializeOwned>(connection: &WMIConnection, query: &str) -> Result<T, HalError> {
    let mut instances: Vec<T> = connection.raw_query(query).map_err(wmi_error)?;
    if instances.len() != 1 {
        return Err(HalError::Unsupported);
    }
    Ok(instances.remove(0))
}

fn path<T: DeserializeOwned + Into<String>>(
    connection: &WMIConnection,
    class: &str,
) -> Result<String, HalError> {
    single::<T>(connection, &format!("SELECT * FROM {class}")).map(Into::into)
}

fn read_game_zone(connection: &WMIConnection, path: &str, method: &str) -> Result<u32, HalError> {
    connection
        .exec_instance_method::<GameZone, FanData>(path, method, ())
        .map(|output| output.data)
        .map_err(wmi_error)
}

fn write_game_zone(connection: &WMIConnection, path: &str, data: u32) -> Result<(), HalError> {
    let method = "SetSmartFanMode";
    let input = connection
        .get_object(GAME_ZONE)
        .map_err(wmi_error)?
        .get_method(method)
        .map_err(wmi_error)?
        .ok_or(HalError::Unsupported)?
        .spawn_instance()
        .map_err(wmi_error)?;
    input
        .put_property("Data", Variant::UI4(data))
        .map_err(wmi_error)?;
    if let Some(output) = connection
        .exec_method(path, method, Some(&input))
        .map_err(wmi_error)?
        && output
            .list_properties()
            .map_err(wmi_error)?
            .iter()
            .any(|name| name.eq_ignore_ascii_case("ReturnValue"))
    {
        let code = output.get_property("ReturnValue").map_err(wmi_error)?;
        if !matches!(
            code,
            Variant::Bool(true) | Variant::UI4(0) | Variant::I4(0) | Variant::Null | Variant::Empty
        ) {
            return Err(HalError::Backend(format!("{method} returned {code:?}")));
        }
    }
    Ok(())
}

fn read_capability(connection: &WMIConnection, path: &str, id: u32) -> Result<u32, HalError> {
    let method = "GetFeatureValue";
    let output = call_method(
        connection,
        path,
        OTHER_METHOD,
        method,
        [("IDs", Variant::UI4(id))],
    )?
    .ok_or(HalError::Unsupported)?;
    verify_return_code(Some(&output), method)?;
    read_number(&output, "value")
}

fn call_method(
    wmi: &WMIConnection,
    object: &str,
    class: &str,
    method: &str,
    values: impl IntoIterator<Item = (&'static str, Variant)>,
) -> Result<Option<IWbemClassWrapper>, HalError> {
    let input = wmi
        .get_object(class)
        .map_err(wmi_error)?
        .get_method(method)
        .map_err(wmi_error)?
        .ok_or(HalError::Unsupported)?
        .spawn_instance()
        .map_err(wmi_error)?;
    for (name, value) in values {
        input.put_property(name, value).map_err(wmi_error)?;
    }
    wmi.exec_method(object, method, Some(&input))
        .map_err(wmi_error)
}

fn verify_return_code(output: Option<&IWbemClassWrapper>, method: &str) -> Result<(), HalError> {
    if let Some(out) = output
        && out
            .list_properties()
            .map_err(wmi_error)?
            .iter()
            .any(|key| key.eq_ignore_ascii_case("ReturnValue"))
        && !matches!(
            out.get_property("ReturnValue").map_err(wmi_error)?,
            Variant::Bool(true) | Variant::UI4(0) | Variant::I4(0) | Variant::Null | Variant::Empty
        )
    {
        return Err(HalError::Backend(format!("{method} reported a failure")));
    }
    Ok(())
}

fn read_number(output: &IWbemClassWrapper, key: &str) -> Result<u32, HalError> {
    match output.get_property(key).map_err(wmi_error)? {
        Variant::UI4(value) => Ok(value),
        Variant::UI2(value) => Ok(value.into()),
        Variant::I4(value) => u32::try_from(value).map_err(|_| HalError::Unsupported),
        _ => Err(HalError::Unsupported),
    }
}

fn decode_mode(data: u32) -> Option<PerformanceMode> {
    match data {
        1 => Some(PerformanceMode::Quiet),
        2 => Some(PerformanceMode::Balanced),
        3 | 0xe0 => Some(PerformanceMode::Performance),
        _ => None,
    }
}

fn wmi_error(error: WMIError) -> HalError {
    match error {
        WMIError::HResultError { hres } => match hres as u32 {
            0x8007_0005 | 0x8004_1003 => HalError::AccessDenied,
            0x8004_1002 | 0x8004_100e | 0x8004_1010 | 0x8004_102e => HalError::Unsupported,
            _ => HalError::Backend(error.to_string()),
        },
        WMIError::ResultEmpty => HalError::Unsupported,
        _ => HalError::Backend(error.to_string()),
    }
}

fn worker_stopped() -> HalError {
    HalError::Backend("WMI worker stopped".into())
}

fn decode_utility_key(key: u32) -> Option<HardwareEvent> {
    match key {
        0 => None,
        2 | 3 | 0x04 | 0x05 | 0x1e | 0x1f => Some(HardwareEvent::PeripheralLocksChanged),
        64..=66 => Some(HardwareEvent::WhiteBacklightChanged),
        16 | 0x0041_002a => Some(HardwareEvent::RefreshRateHotkey),
        // Other BIOS-specific Lenovo Fn utility codes still refresh backlight & lock readback
        // without ever triggering Fn+R refresh-rate switching.
        _ => Some(HardwareEvent::UtilityHotkey),
    }
}

#[cfg(test)]
mod utility_hotkey_tests {
    use super::*;
    #[test]
    fn emits_only_known_hotkeys() {
        assert_eq!(
            decode_utility_key(2),
            Some(HardwareEvent::PeripheralLocksChanged)
        );
        assert_eq!(
            decode_utility_key(3),
            Some(HardwareEvent::PeripheralLocksChanged)
        );
        assert_eq!(
            decode_utility_key(0x1e),
            Some(HardwareEvent::PeripheralLocksChanged)
        );
        assert_eq!(
            decode_utility_key(0x1f),
            Some(HardwareEvent::PeripheralLocksChanged)
        );
        for code in [64, 65, 66] {
            assert_eq!(
                decode_utility_key(code),
                Some(HardwareEvent::WhiteBacklightChanged)
            );
        }
        assert_eq!(
            decode_utility_key(16),
            Some(HardwareEvent::RefreshRateHotkey)
        );
        assert_eq!(
            decode_utility_key(0x0041_002a),
            Some(HardwareEvent::RefreshRateHotkey)
        );
        assert_eq!(decode_utility_key(0), None);
        assert_eq!(decode_utility_key(99), Some(HardwareEvent::UtilityHotkey));
    }
}
