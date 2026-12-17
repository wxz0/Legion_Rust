//! The on-disk unsigned-plugin approval journal is accessible only to Administrators and SYSTEM.

use std::{
    ffi::c_void,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
    ptr::{addr_of, null_mut},
    sync::atomic::{AtomicU64, Ordering},
};

use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree},
        Security::{
            ACCESS_ALLOWED_ACE,
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
                SDDL_REVISION_1, SE_FILE_OBJECT,
            },
            DACL_SECURITY_INFORMATION, GetAce, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
            SECURITY_ATTRIBUTES, WinBuiltinAdministratorsSid, WinLocalSystemSid,
        },
        Storage::FileSystem::{
            CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            FILE_SHARE_WRITE, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
            READ_CONTROL,
        },
    },
    w,
};

use super::{
    app_data,
    interactive_user::{self, wide},
};

pub const APPROVAL_LIMIT: u64 = 512 * 1024;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct LocalMemory(*mut c_void);

impl Drop for LocalMemory {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn descriptor() -> io::Result<LocalMemory> {
    let mut raw = null_mut();
    let result = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"),
            SDDL_REVISION_1,
            &mut raw,
            null_mut(),
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(LocalMemory(raw))
}

fn permissions(memory: &LocalMemory) -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: memory.0,
        bInheritHandle: 0,
    }
}

fn checked_open(path: &Path, directory: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    if directory {
        options.access_mode(READ_CONTROL);
    } else {
        options.read(true);
    }
    let file = options
        .share_mode(FILE_SHARE_READ | if directory { FILE_SHARE_WRITE } else { 0 })
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & 0x400 != 0 || metadata.is_dir() != directory {
        return Err(io::Error::other("redirected machine approval storage"));
    }
    verify_acl(&file)?;
    Ok(file)
}

fn verify_acl(file: &File) -> io::Result<()> {
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut security = null_mut();
    unsafe {
        let result = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut security,
        );
        if result != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        let _security = LocalMemory(security);
        let invalid = || {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe machine approval ACL",
            )
        };
        if owner.is_null()
            || acl.is_null()
            || (*acl).AceCount != 2
            || (IsWellKnownSid(owner, WinBuiltinAdministratorsSid) == 0
                && IsWellKnownSid(owner, WinLocalSystemSid) == 0)
        {
            return Err(invalid());
        }
        let mut admin = false;
        let mut system = false;
        for index in 0..2 {
            let mut ace = null_mut();
            if GetAce(acl, index, &mut ace) == 0 {
                return Err(invalid());
            }
            let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
            // ACCESS_ALLOWED_ACE_TYPE is zero. The OS has validated the returned descriptor.
            if (*ace).Header.AceType != 0 || (*ace).Mask != FILE_ALL_ACCESS {
                return Err(invalid());
            }
            let sid = addr_of!((*ace).SidStart).cast_mut().cast();
            admin |= IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0;
            system |= IsWellKnownSid(sid, WinLocalSystemSid) != 0;
        }
        if !admin || !system {
            return Err(invalid());
        }
    }
    Ok(())
}

struct Journal {
    path: PathBuf,
    _locks: Vec<File>,
}

fn journal(create: bool) -> io::Result<Journal> {
    let sid = interactive_user::sid()?;
    let root = app_data::machine_data()?;
    let parent = root
        .parent()
        .ok_or_else(|| io::Error::other("ProgramData is unavailable"))?;
    let mut locks = Vec::new();
    for directory in parent
        .ancestors()
        .filter(|path| path.has_root())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let lock = OpenOptions::new()
            .access_mode(0x80) // FILE_READ_ATTRIBUTES
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(directory)?;
        if lock.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("redirected ProgramData"));
        }
        locks.push(lock);
    }
    locks.push(checked_open(&root, true)?);
    let directory = root.join("approved_local");
    if create {
        let security = descriptor()?;
        let attrs = permissions(&security);
        if unsafe { CreateDirectoryW(wide(directory.as_os_str()).as_ptr(), &attrs) } == 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
    }
    locks.push(checked_open(&directory, true)?);
    Ok(Journal {
        path: directory.join(format!("{sid}.json")),
        _locks: locks,
    })
}

pub fn read_approvals() -> io::Result<Option<Vec<u8>>> {
    let result = journal(false).and_then(|journal| {
        let mut bytes = Vec::new();
        checked_open(&journal.path, false)?
            .take(APPROVAL_LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > APPROVAL_LIMIT {
            return Err(io::Error::other(
                "machine approval journal exceeds its size limit",
            ));
        }
        Ok(bytes)
    });
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

pub fn write_approvals(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() as u64 > APPROVAL_LIMIT {
        return Err(io::Error::other(
            "machine approval journal exceeds its size limit",
        ));
    }
    let journal = journal(true)?;
    match checked_open(&journal.path, false) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let security = descriptor()?;
    let attrs = permissions(&security);
    let temp = journal.path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let temp_wide = wide(temp.as_os_str());
    let handle = unsafe {
        CreateFileW(
            temp_wide.as_ptr(),
            GENERIC_WRITE,
            0,
            &attrs,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let mut file = unsafe { File::from_raw_handle(handle) };
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        let dest = wide(journal.path.as_os_str());
        if unsafe {
            MoveFileExW(
                temp_wide.as_ptr(),
                dest.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub fn remove_approvals() -> io::Result<()> {
    let result = journal(false).and_then(|journal| {
        drop(checked_open(&journal.path, false)?);
        fs::remove_file(journal.path)
    });
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
