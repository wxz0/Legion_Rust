use super::{Entry, Id, State, backend, conflicts, exact_binary, normalized};
use legion_common::HalError;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    ptr::null,
};
use windows_sys::Win32::System::Services::*;

pub(super) const JOURNAL_KEY: &str = "MachineServices";
const NAMES: &[&str] = &[
    "LZService",
    "LenovoVantageService",
    "ImControllerService",
    "LenovoLightingService",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum StartType {
    Automatic,
    Manual,
    Disabled,
}

impl StartType {
    fn read(value: u32) -> Option<Self> {
        match value {
            SERVICE_AUTO_START => Some(Self::Automatic),
            SERVICE_DEMAND_START => Some(Self::Manual),
            SERVICE_DISABLED => Some(Self::Disabled),
            _ => None,
        }
    }

    fn raw(self) -> u32 {
        match self {
            Self::Automatic => SERVICE_AUTO_START,
            Self::Manual => SERVICE_DEMAND_START,
            Self::Disabled => SERVICE_DISABLED,
        }
    }
}

pub(super) fn discover(roots: &[PathBuf; 2]) -> Result<Vec<Entry>, HalError> {
    let manager = conflicts::connect()?;
    let windows = super::super::game_store::windows_directory().map_err(backend)?;
    let mut entries = Vec::new();
    for &name in NAMES {
        let Some(service) = conflicts::open(&manager, name, SERVICE_QUERY_CONFIG)? else {
            continue;
        };
        let config = conflicts::service_start_config(&service)?;
        if let Some(start_type) = StartType::read(config.start_type)
            && config.service_type == SERVICE_WIN32_OWN_PROCESS
            && let Some(exe) = service_executable(name, &config.image, roots, Path::new(&windows))
        {
            entries.push(Entry {
                id: Id::Service { name: name.into() },
                signature: config.image,
                exe,
                state: State::Service(start_type),
                task: None,
            });
        }
    }
    Ok(entries)
}

pub(super) fn replace(
    name: &str,
    signature: &str,
    from: StartType,
    to: StartType,
) -> Result<(), HalError> {
    let manager = conflicts::connect()?;
    let service = checked_service(&manager, name, signature, from, SERVICE_CHANGE_CONFIG)?;
    // Change the SCM start type only. The separate delayed-start configuration stays intact.
    if unsafe {
        ChangeServiceConfigW(
            service.0,
            SERVICE_NO_CHANGE,
            to.raw(),
            SERVICE_NO_CHANGE,
            null(),
            null(),
            std::ptr::null_mut(),
            null(),
            null(),
            null(),
            null(),
        )
    } == 0
    {
        return Err(conflicts::last_error());
    }
    let current = conflicts::service_start_config(&service)?;
    if current.start_type != to.raw() || current.image != signature {
        return Err(HalError::Conflict);
    }
    Ok(())
}

pub(super) fn stop(name: &str, signature: &str) -> Result<(), HalError> {
    let manager = conflicts::connect()?;
    let service = checked_service(
        &manager,
        name,
        signature,
        StartType::Disabled,
        SERVICE_STOP | SERVICE_QUERY_STATUS,
    )?;
    conflicts::stop_open_service(&service)
}

fn checked_service(
    manager: &conflicts::Sc,
    name: &str,
    signature: &str,
    start_type: StartType,
    access: u32,
) -> Result<conflicts::Sc, HalError> {
    if !NAMES.contains(&name) {
        return Err(HalError::Unsupported);
    }
    let service =
        conflicts::open(manager, name, SERVICE_QUERY_CONFIG | access)?.ok_or(HalError::Conflict)?;
    let config = conflicts::service_start_config(&service)?;
    if config.service_type != SERVICE_WIN32_OWN_PROCESS
        || config.start_type != start_type.raw()
        || config.image != signature
    {
        return Err(HalError::Conflict);
    }
    Ok(service)
}

fn service_executable(
    name: &str,
    command: &str,
    roots: &[PathBuf; 2],
    windows: &Path,
) -> Option<PathBuf> {
    let path = image_path(command)?;
    let expected = expected_path(name, &path, roots, windows)?;
    exact_binary(&path, &expected)
}

fn image_path(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    // The identified services use a literal executable path without command-line arguments.
    let image = if command.starts_with('"') {
        command.strip_prefix('"')?.strip_suffix('"')?
    } else {
        command
    };
    let path = Path::new(image).components().collect::<PathBuf>();
    super::super::game_store::normalize_local(&normalized(&path)).map(PathBuf::from)
}

fn expected_path(name: &str, path: &Path, roots: &[PathBuf; 2], windows: &Path) -> Option<PathBuf> {
    if name == "ImControllerService" {
        return Some(windows.join(r"Lenovo\ImController\Service\Lenovo.Modern.ImController.exe"));
    }
    roots.iter().find_map(|root| match name {
        "LZService" => {
            let expected = root.join(r"Lenovo\LegionZone\LZService.exe");
            (normalized(&expected) == normalized(path)).then_some(expected)
        }
        "LenovoVantageService" => {
            let dir = root.join(r"Lenovo\VantageService");
            let image = normalized(path);
            let prefix = format!("{}\\", normalized(&dir));
            let relative = image.strip_prefix(&prefix)?;
            let (version, file) = relative.rsplit_once('\\').unwrap_or(("", relative));
            if file != "lenovovantageservice.exe"
                || (!version.is_empty()
                    && !version.split('.').all(|piece| {
                        !piece.is_empty() && piece.bytes().all(|byte| byte.is_ascii_digit())
                    }))
            {
                return None;
            }
            Some(dir.join(relative))
        }
        "LenovoLightingService" => {
            let dir = root.join(r"Lenovo\LegionZone");
            let image = normalized(path);
            let prefix = format!("{}\\", normalized(&dir));
            let relative = image.strip_prefix(&prefix)?;
            let file = Path::new(relative).file_name()?.to_str()?;
            if !file.eq_ignore_ascii_case("LenovoLightingService.exe") {
                return None;
            }
            Some(dir.join(relative))
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_confirmed_service_images_without_accepting_other_directories() {
        let roots = [
            PathBuf::from(r"C:\Program Files"),
            PathBuf::from(r"C:\Program Files (x86)"),
        ];
        let windows = Path::new(r"C:\Windows");
        for (name, command) in [
            (
                "LZService",
                r#""C:\Program Files (x86)\Lenovo\LegionZone\LZService.exe""#,
            ),
            (
                "LenovoVantageService",
                r#""C:\Program Files (x86)\Lenovo\VantageService\\5.1.2611.12\LenovoVantageService.exe""#,
            ),
            (
                "ImControllerService",
                r"C:\WINDOWS\Lenovo\ImController\Service\Lenovo.Modern.ImController.exe",
            ),
            (
                "LenovoLightingService",
                r#""C:\Program Files (x86)\Lenovo\LegionZone\SESDK\LenovoLightingService.exe""#,
            ),
        ] {
            let path = image_path(command).unwrap();
            assert_eq!(
                normalized(&expected_path(name, &path, &roots, windows).unwrap()),
                normalized(&path)
            );
        }
        let name = "LenovoVantageService";
        for command in [
            r"C:\Temp\LenovoVantageService.exe",
            r"C:\Program Files (x86)\Lenovo\VantageServiceFake\LenovoVantageService.exe",
            r"C:\Program Files (x86)\Lenovo\VantageService\nested\1.2.3\LenovoVantageService.exe",
        ] {
            assert!(expected_path(name, &image_path(command).unwrap(), &roots, windows).is_none());
        }
        let name = "LenovoLightingService";
        for command in [
            r"C:\Temp\LenovoLightingService.exe",
            r"C:\Program Files (x86)\Lenovo\LegionZoneFake\SESDK\LenovoLightingService.exe",
            r"C:\Program Files (x86)\Lenovo\LegionZone\SESDK\OtherService.exe",
        ] {
            assert!(expected_path(name, &image_path(command).unwrap(), &roots, windows).is_none());
        }
        assert!(image_path(r#""C:\Safe\LZService.exe" --flag"#).is_none());
        assert!(StartType::read(SERVICE_BOOT_START).is_none());
    }
}
