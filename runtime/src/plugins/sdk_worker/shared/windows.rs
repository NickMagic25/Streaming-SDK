//! Private duplex stdio pipes. Only the host ends use overlapped I/O so
//! callers can wait directly, with a deadline, without two relay threads.
use super::{Stream, remaining};
use std::{
    io::{self, PipeReader, PipeWriter},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
    },
    Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
        Pipes::{CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS},
    },
};

pub(super) struct Pipe(OwnedHandle, OwnedHandle);
pub(super) const STREAMS: usize = 2;

pub(super) fn pipes() -> io::Result<([Stream; STREAMS], PipeReader, PipeWriter)> {
    let (video, stdin) = pair()?;
    let (audio, stdout) = pair()?;
    Ok(([video, audio], stdin.into(), stdout.into()))
}

fn endpoint(handle: OwnedHandle) -> io::Result<Pipe> {
    // SAFETY: create one private manual-reset event for each direction.
    unsafe {
        let event = windows_sys::Win32::System::Threading::CreateEventW(null(), 1, 0, null());
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Pipe(handle, OwnedHandle::from_raw_handle(event)))
    }
}

fn pair() -> io::Result<(Stream, OwnedHandle)> {
    // Create and connect both ends before launch. The child receives only
    // the synchronous pipe handle, never a name or permission to open it.
    let mut nonce = [0u8; 16];
    // SAFETY: the output slice is exactly the requested length.
    if unsafe {
        BCryptGenRandom(
            null_mut(),
            nonce.as_mut_ptr(),
            16,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    } < 0
    {
        return Err(io::Error::other("cannot generate private pipe name"));
    }
    let name: Vec<u16> = format!(r"\\.\pipe\tsuki-{:032x}", u128::from_ne_bytes(nonce))
        .encode_utf16()
        .chain([0])
        .collect();
    let (access, peer) = (PIPE_ACCESS_DUPLEX, GENERIC_READ | GENERIC_WRITE);
    // SAFETY: name is live and terminated. Both returned handles are checked
    // and transferred to a unique owner before the next fallible operation.
    unsafe {
        let host = CreateNamedPipeW(
            name.as_ptr(),
            access | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            65536,
            0,
            null(),
        );
        if host == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let host = OwnedHandle::from_raw_handle(host);
        let child = CreateFileW(
            name.as_ptr(),
            peer,
            0,
            null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
            null_mut(),
        );
        if child == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let child = OwnedHandle::from_raw_handle(child);
        let mut pid = 0;
        if GetNamedPipeClientProcessId(host.as_raw_handle(), &mut pid) == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid != std::process::id() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok((
            Stream::new(endpoint(host.try_clone()?)?, endpoint(host)?),
            child,
        ))
    }
}

impl Pipe {
    fn transfer(
        &mut self,
        until: Instant,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        remaining(until)?;
        let handle = self.0.as_raw_handle();
        // Reads and writes can overlap on one duplex pipe. Use a separate
        // completion event for each direction.
        let mut op = OVERLAPPED {
            hEvent: self.1.as_raw_handle(),
            ..Default::default()
        };
        let pending = &raw mut op;
        if start(handle, pending) == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(e);
            }
        }
        let left = until.saturating_duration_since(Instant::now());
        let ms = left
            .as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(u32::MAX - 1));
        let mut n = 0;
        // SAFETY: handle, OVERLAPPED and the caller's borrowed buffer remain
        // live until completion, including when cancellation races a reply.
        unsafe {
            if GetOverlappedResultEx(handle, pending, &mut n, ms as u32, 0) == 0 {
                let e = io::Error::last_os_error();
                CancelIoEx(handle, pending);
                GetOverlappedResult(handle, pending, &mut n, 1);
                if e.raw_os_error() == Some(WAIT_TIMEOUT as i32) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                return Err(e);
            }
        }
        if n == 0 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(n as usize)
    }

    pub(super) fn read(&mut self, buf: &mut [u8], until: Instant) -> io::Result<usize> {
        self.transfer(until, |handle, op| {
            // SAFETY: transfer waits for completion before releasing buf.
            unsafe { ReadFile(handle, buf.as_mut_ptr(), buf.len() as u32, null_mut(), op) }
        })
    }

    pub(super) fn write(&mut self, buf: &[u8], until: Instant) -> io::Result<usize> {
        self.transfer(until, |handle, op| {
            // SAFETY: transfer waits for completion before releasing buf.
            unsafe { WriteFile(handle, buf.as_ptr(), buf.len() as u32, null_mut(), op) }
        })
    }
}
