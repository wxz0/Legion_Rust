use std::{
    fs::OpenOptions,
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
    },
    ptr::{NonNull, null_mut},
};

use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_PIPE_BUSY,
        GetLastError, LocalFree,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_GROUPS, TOKEN_QUERY,
        TokenElevation, TokenLogonSid,
    },
    Storage::FileSystem::{
        FILE_APPEND_DATA, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        SECURITY_IDENTIFICATION,
    },
    System::{
        Pipes::GetNamedPipeServerProcessId,
        Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken},
    },
};

use crate::CONNECTION_LIMIT;

// FILE_APPEND_DATA aliases FILE_CREATE_PIPE_INSTANCE on named pipes.
const CLIENT_RIGHTS: u32 = (FILE_GENERIC_READ | FILE_GENERIC_WRITE) & !FILE_APPEND_DATA;

#[derive(Clone)]
pub struct Endpoint {
    path: String,
    logon_sid: String,
    mock: bool,
    server_pid: Option<u32>,
}

impl Endpoint {
    pub fn current(mock: bool) -> io::Result<Self> {
        if mock && let Some(instance) = std::env::var_os("LEGION_MOCK_INSTANCE") {
            let instance = instance
                .to_str()
                .filter(|name| {
                    !name.is_empty()
                        && name.len() <= 48
                        && name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                })
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "invalid mock instance name")
                })?;
            return Self::new(&format!("mock.{instance}"), true);
        }
        Self::new(if mock { "mock" } else { "agent" }, mock)
    }

    fn new(name: &str, mock: bool) -> io::Result<Self> {
        let logon_sid = logon_sid()?;
        let path = format!(r"\\.\pipe\LegionRust.v1.{name}.{logon_sid}");
        Ok(Self {
            path,
            logon_sid,
            mock,
            server_pid: None,
        })
    }

    pub fn expect_server_pid(&mut self, pid: u32) {
        self.server_pid = Some(pid);
    }

    pub fn claim_agent(&self) -> io::Result<Option<OwnedHandle>> {
        // The pipe suffix already includes the production/mock mode and TokenLogonSid.
        let suffix = self.path.rsplit_once('\\').expect("named pipe path").1;
        let name = format!(r"Local\{suffix}.Instance");
        let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
        let handle = unsafe { CreateMutexW(null_mut(), 0, wide.as_ptr()) };
        let error = unsafe { GetLastError() };
        if handle.is_null() {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        Ok((error != ERROR_ALREADY_EXISTS).then_some(handle))
    }

    pub(crate) fn listener(&self) -> io::Result<Listener> {
        // Elevated server instances are created by Administrators or SYSTEM.
        // Mock instances run without elevation on a separate pipe name.
        let rights = if self.mock {
            String::from("FA")
        } else {
            require_elevation()?;
            format!("0x{CLIENT_RIGHTS:x}")
        };
        let sddl = format!(
            "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;RC;;;OW)(A;;{rights};;;{})S:(ML;;NW;;;ME)",
            self.logon_sid
        );
        let wide = sddl.encode_utf16().chain([0]).collect::<Vec<_>>();
        let mut descriptor = null_mut();
        // The conversion copies the input and allocates a descriptor with LocalAlloc.
        let result = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Listener {
            path: self.path.clone(),
            descriptor: LocalMemory(NonNull::new(descriptor).expect("descriptor was allocated")),
        })
    }

    pub(crate) fn open(&self) -> io::Result<NamedPipeClient> {
        let file = OpenOptions::new()
            .access_mode(CLIENT_RIGHTS)
            .share_mode(0)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(&self.path)?;
        if let Some(expected) = self.server_pid {
            let mut pid = 0;
            if unsafe { GetNamedPipeServerProcessId(file.as_raw_handle(), &mut pid) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if pid != expected {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the pipe belongs to a different Agent process",
                ));
            }
        }
        // The handle is an overlapped pipe in byte mode. Ownership transfers to Tokio.
        unsafe { NamedPipeClient::from_raw_handle(file.into_raw_handle()) }
    }
}

pub(crate) struct Listener {
    path: String,
    descriptor: LocalMemory<std::ffi::c_void>,
}

// The descriptor is an owned, immutable local allocation and may be freed on any thread.
unsafe impl Send for Listener {}

impl Listener {
    pub(crate) fn create(&self, first: bool) -> io::Result<NamedPipeServer> {
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.descriptor.0.as_ptr(),
            bInheritHandle: 0,
        };
        // CreateNamedPipeW copies the valid descriptor before returning.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .max_instances(CONNECTION_LIMIT as usize)
                .create_with_security_attributes_raw(
                    &self.path,
                    (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
                )
        }
    }
}

pub(crate) fn can_retry(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_FILE_NOT_FOUND | ERROR_PIPE_BUSY)
    )
}

struct LocalMemory<T>(NonNull<T>);

impl<T> Drop for LocalMemory<T> {
    fn drop(&mut self) {
        // This allocation was returned by a Win32 LocalAlloc-backed conversion.
        unsafe { LocalFree(self.0.as_ptr().cast()) };
    }
}

fn query_token() -> io::Result<OwnedHandle> {
    let mut token = null_mut();
    // The current process pseudo-handle is valid and the output is a new token handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

fn require_elevation() -> io::Result<()> {
    let token = query_token()?;
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    // The process token is queryable and the output buffer fits TOKEN_ELEVATION.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if elevation.TokenIsElevated == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the hardware agent requires an elevated Windows session",
        ));
    }
    Ok(())
}

fn logon_sid() -> io::Result<String> {
    let token = query_token()?;
    let mut size = 0;
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenLogonSid,
            null_mut(),
            0,
            &mut size,
        )
    };
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        || size < size_of::<TOKEN_GROUPS>() as u32
    {
        return Err(error);
    }
    // Word alignment covers TOKEN_GROUPS and the variable-length SID in the output.
    let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenLogonSid,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let groups = unsafe { &*buffer.as_ptr().cast::<TOKEN_GROUPS>() };
    if groups.GroupCount != 1 {
        return Err(io::Error::other("token has no unique logon SID"));
    }
    let mut sid = null_mut();
    if unsafe { ConvertSidToStringSidW(groups.Groups[0].Sid, &mut sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = LocalMemory(NonNull::new(sid).expect("SID string was allocated"));
    // The conversion returns a valid NUL-terminated UTF-16 SID string.
    let ptr = sid.0.as_ptr();
    let len = (0..)
        .find(|&index| unsafe { *ptr.add(index) == 0 })
        .unwrap();
    Ok(String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(ptr, len)
    }))
}

#[cfg(test)]
pub(crate) fn test_endpoint() -> io::Result<Endpoint> {
    Endpoint::new(&format!("test-{}", std::process::id()), true)
}
