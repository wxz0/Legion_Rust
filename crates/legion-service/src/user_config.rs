use std::{
    fs,
    io::{self, Read},
    path::Path,
};

fn check_path(path: &Path) -> io::Result<()> {
    for candidate in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        let info = match candidate.symlink_metadata() {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        #[cfg(windows)]
        let redirected = std::os::windows::fs::MetadataExt::file_attributes(&info) & 0x400 != 0;
        #[cfg(not(windows))]
        let redirected = info.file_type().is_symlink();
        let expected_type = if candidate == path {
            info.is_file()
        } else {
            info.is_dir()
        };
        if redirected || !expected_type {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "redirected or invalid configuration path",
            ));
        }
    }
    Ok(())
}

fn oversized(max_bytes: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("configuration file exceeds {max_bytes} bytes"),
    )
}

pub(crate) fn read(path: &Path, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
    check_path(path)?;
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(oversized(max_bytes));
    }
    Ok(Some(bytes))
}

pub(crate) fn save(path: &Path, max_bytes: u64, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() as u64 > max_bytes {
        return Err(oversized(max_bytes));
    }
    crate::automation::write_atomic_file(path, bytes, check_path)
}

pub(crate) fn remove(path: &Path) -> io::Result<()> {
    check_path(path)?;
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(windows)]
pub(crate) fn as_user<T, E: From<io::Error>>(
    mock_dir: Option<&Path>,
    name: &str,
    action: impl FnOnce(&Path) -> Result<T, E>,
) -> Result<T, E> {
    use legion_hal::backends::{app_data, interactive_user};
    // An explicitly isolated mock uses the test runner's own directory and identity.
    if let Some(dir) = mock_dir {
        return action(&dir.join(name));
    }
    interactive_user::as_user(|| action(&app_data::product_data()?.join(name)))?
}
