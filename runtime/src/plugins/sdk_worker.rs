//! Share one SDK User process across the core session. Host-owned handles,
//! credentials and native objects never form part of the worker protocol.
use super::authority;
use crate::control::Result;
use std::borrow::Cow;

#[path = "../../native/core-builtin/dispatch.rs"]
mod dispatch;
pub(crate) use dispatch::*;
#[cfg(all(test, any(windows, target_os = "linux")))]
mod bench;
#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod video_tests;

pub(crate) struct Builtin {
    owner: &'static str,
    mode: Execution,
}

enum Execution {
    Native(Handler),
    #[cfg(any(windows, target_os = "linux"))]
    User(shared::Channel),
}

impl std::fmt::Debug for Builtin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Builtin")
            .field("owner", &self.owner)
            .finish()
    }
}

impl Builtin {
    pub(crate) fn new(owner: &'static str) -> Result<Self> {
        let native = handler(owner).ok_or("unknown core plugin")?;
        if authority::isolated() {
            #[cfg(any(windows, target_os = "linux"))]
            return Self::start_user(owner);
            #[cfg(not(any(windows, target_os = "linux")))]
            return Err("SDK User workers require Linux or Windows".into());
        }
        Ok(Self {
            owner,
            mode: Execution::Native(native),
        })
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn start_user(owner: &'static str) -> Result<Self> {
        let channel = shared::Channel::open(owner)?;
        Ok(Self {
            owner,
            mode: Execution::User(channel),
        })
    }

    fn native_request(owner: &str, run: Handler, input: &[u8], max: usize) -> Result<Vec<u8>> {
        if input.len() > LIMIT || max > LIMIT {
            return Err("oversized core plugin exchange".into());
        }
        run(input)
            .filter(|r| r.len() <= max)
            .ok_or_else(|| format!("{owner} refused the request").into())
    }

    pub(crate) fn request(&mut self, input: &[u8], max: usize) -> Result<Vec<u8>> {
        match &mut self.mode {
            Execution::Native(run) => Self::native_request(self.owner, *run, input, max),
            #[cfg(any(windows, target_os = "linux"))]
            Execution::User(channel) => channel.call(input, max),
        }
    }

    // For frequent, serialized exchanges the caller appends the payload
    // to the channel's buffer and consumes the reply before its next call.
    pub(crate) fn request_with(
        &mut self,
        max: usize,
        append: impl FnOnce(&mut Vec<u8>) -> Result<()>,
    ) -> Result<Cow<'_, [u8]>> {
        match &mut self.mode {
            Execution::Native(run) => {
                let mut data = Vec::new();
                append(&mut data)?;
                Self::native_request(self.owner, *run, &data, max).map(Cow::Owned)
            }
            #[cfg(any(windows, target_os = "linux"))]
            Execution::User(channel) => channel.call_with(max, append).map(Cow::Borrowed),
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
mod shared;
#[cfg(any(windows, target_os = "linux"))]
#[path = "../../native/core-builtin/wire.rs"]
mod wire;
#[cfg(any(windows, target_os = "linux"))]
pub(crate) use shared::shutdown;

#[cfg(any(windows, target_os = "linux"))]
mod isolation {
    use super::{shared::Channel, *};
    use std::{
        ffi::{CStr, c_char, c_void},
        path::PathBuf,
        ptr,
        sync::Mutex,
    };

    #[unsafe(no_mangle)]
    pub extern "C" fn m7_core_isolated() -> i32 {
        authority::isolated().into()
    }

    #[cfg(target_os = "linux")]
    unsafe fn library_path(path: *const c_void) -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: the caller holds a nul-terminated loader path for this call.
        std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path.cast()) }.to_bytes()).into()
    }

    #[cfg(windows)]
    unsafe fn library_path(path: *const c_void) -> PathBuf {
        use std::os::windows::ffi::OsStringExt;
        let path = path.cast::<u16>();
        let mut n = 0;
        // SAFETY: the caller holds a nul-terminated Windows loader path.
        unsafe {
            while *path.add(n) != 0 {
                n += 1;
            }
            std::ffi::OsString::from_wide(std::slice::from_raw_parts(path, n)).into()
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn m7_sdk_start(
        owner: *const c_char,
        path: *const c_void,
    ) -> *mut c_void {
        use crate::plugins::packaged::Slot;
        if !authority::isolated() || owner.is_null() || path.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: only the built-in, trusted C bridges supply these constants and paths.
        let (id, slot) = match unsafe { CStr::from_ptr(owner) }.to_bytes() {
            b"core.vrr" => ("core.vrr", Slot::Pacing),
            b"core.video-repair.fsr3" => ("core.video-repair.fsr3", Slot::VideoRepair),
            _ => return ptr::null_mut(),
        };
        if !authority::active().is_ok_and(|command| command.permits(slot)) {
            return ptr::null_mut();
        }
        // Only the exact stock binding can select an embedded role. No
        // executable bytes or paths from this package enter the sandbox.
        let library = unsafe { library_path(path) };
        if !library.is_absolute() || library.file_stem() != Some(id.as_ref()) {
            return ptr::null_mut();
        }
        match Channel::open(id) {
            Ok(channel) => Box::into_raw(Box::new(Mutex::new(channel))).cast(),
            Err(e) => {
                eprintln!("[plugins] {id}: SDK worker unavailable: {e}");
                ptr::null_mut()
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn m7_sdk_call(
        handle: *mut c_void,
        request: *const c_void,
        request_len: usize,
        reply: *mut c_void,
        reply_len: usize,
    ) -> i32 {
        // SAFETY: the ordinary operation requires only the first channel.
        unsafe {
            exchange(
                handle,
                request,
                request_len,
                reply,
                reply_len,
                Channel::call_ref,
            )
        }
    }

    #[cfg(windows)]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn m7_sdk_call_during(
        handle: *mut c_void,
        request: *const c_void,
        request_len: usize,
        reply: *mut c_void,
        reply_len: usize,
        draw: unsafe extern "C" fn(*mut c_void),
        context: *mut c_void,
    ) -> i32 {
        // SAFETY: the presenter supplies its own synchronous callback and
        // stack context. Neither is retained or included in the request.
        unsafe {
            exchange(
                handle,
                request,
                request_len,
                reply,
                reply_len,
                |channel, data, max| channel.call_during(data, max, Some(&mut || draw(context))),
            )
        }
    }

    #[cfg(windows)]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn m7_sdk_plan_repair(
        planner: *mut c_void,
        repair: *mut c_void,
        request: *const c_void,
        request_len: usize,
        reply: *mut c_void,
        reply_len: usize,
    ) -> i32 {
        if repair.is_null() || planner == repair {
            return -1;
        }
        // SAFETY: both channels belong to this presenter and remain open
        // until all of its callbacks have returned.
        unsafe {
            exchange(
                planner,
                request,
                request_len,
                reply,
                reply_len,
                |channel, data, max| {
                    // Only this operation locks both, always planner first.
                    let peer = (&*repair.cast::<Mutex<Channel>>())
                        .lock()
                        .map_err(|_| "repair channel unavailable")?;
                    channel.plan_repair(&peer, data, max)
                },
            )
        }
    }

    unsafe fn exchange(
        handle: *mut c_void,
        request: *const c_void,
        request_len: usize,
        reply: *mut c_void,
        reply_len: usize,
        run: impl for<'a> FnOnce(&'a mut Channel, &[u8], usize) -> Result<&'a [u8]>,
    ) -> i32 {
        if handle.is_null()
            || request.is_null()
            || reply.is_null()
            || request_len > LIMIT
            || reply_len > LIMIT
        {
            return -1;
        }
        // SAFETY: the C broker holds the handle until all callbacks join and
        // supplies two live buffers of the fixed sizes in its own ABI.
        let worker = unsafe { &*handle.cast::<Mutex<Channel>>() };
        let input = unsafe { std::slice::from_raw_parts(request.cast::<u8>(), request_len) };
        let Ok(mut channel) = worker.lock() else {
            return -1;
        };
        let bytes = match run(&mut channel, input, reply_len) {
            Ok(data) if data.len() == reply_len => data,
            Ok(_) => return -1,
            Err(error) => {
                eprintln!("[plugins] {error}");
                return -1;
            }
        };
        // SAFETY: the length check above guarantees exactly reply_len bytes.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), reply.cast(), reply_len) };
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn m7_sdk_stop(handle: *mut c_void) {
        if !handle.is_null() {
            // SAFETY: final transfer of the unique handle created by m7_sdk_start.
            drop(unsafe { Box::from_raw(handle.cast::<Mutex<Channel>>()) });
        }
    }
}

#[test]
fn all_compiled_plugins_have_an_isolated_role() {
    for plugin in super::compiled() {
        assert!(handler(plugin.id).is_some(), "no worker for {}", plugin.id);
    }
    assert!(handler("core.launcher-ui").is_some());
    assert!(handler("core.unknown").is_none());
}
