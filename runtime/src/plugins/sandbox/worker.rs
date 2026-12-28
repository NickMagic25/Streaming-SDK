//! One independent process per approved filter. No plugin pointers, callbacks, paths or sizes
//! are accepted by the viewer. Only a complete, host-sized frame is returned.
use super::local::Image;
use crate::{
    control::Result,
    plugins::manifest::Config,
    video::{FrameMeta, Mode, Profile},
};
use std::{
    ffi::{CString, c_char},
    fs::{self, File},
    io::{IoSlice, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            fs::{FileTypeExt, MetadataExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use streaming_plugins::native::{KeyValue, with_settings};

unsafe extern "C" {
    fn m7_worker_open(
        image: *const c_char,
        id: *const c_char,
        settings: *const KeyValue,
        mode: *const u32,
        node: *const c_char,
    ) -> i32;
    fn m7_worker_filter(data: *mut u8, len: usize, meta: *const FrameMeta) -> i32;
    fn m7_worker_close();
}

// Only PCI identities selected by the operator. A module never chooses a path.
fn render_node(pci: &str) -> Result<Option<CString>> {
    if pci.is_empty() {
        return Ok(None);
    }
    if pci.len() != 12
        || !pci.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b':',
            10 => b == b'.',
            _ => b.is_ascii_hexdigit(),
        })
    {
        return Err("invalid GPU identity".into());
    }
    let node = fs::canonicalize(format!("/dev/dri/by-path/pci-{pci}-render"))?;
    let metadata = fs::symlink_metadata(&node)?;
    let minor = libc::minor(metadata.rdev());
    if !metadata.file_type().is_char_device()
        || libc::major(metadata.rdev()) != 226
        || !(128..192).contains(&minor)
        || node != std::path::Path::new(&format!("/dev/dri/renderD{minor}"))
        || fs::canonicalize(format!("/sys/class/drm/renderD{minor}/device"))?
            .file_name()
            .and_then(|s| s.to_str())
            != Some(pci)
    {
        return Err("selected GPU render node unavailable".into());
    }
    Ok(Some(CString::new(node.as_os_str().as_encoded_bytes())?))
}

enum Process {
    Library(Child),
    Sdk(vibeshine_sdk_sandbox::WorkerProcess<vibeshine_sdk_sandbox::Local>),
}
pub(crate) struct Filter {
    child: Process,
    socket: UnixStream,
    output: Vec<u8>,
}

fn frame_sockets(bytes: usize) -> std::io::Result<(UnixStream, UnixStream)> {
    let pair = UnixStream::pair()?;
    // Linux doubles SO_SNDBUF for bookkeeping. Allow roughly a third
    // of a frame to queue in each direction so a busy reader can keep
    // up without buffering an entire frame. The kernel may clamp this.
    let target = (bytes / 6).min(512 * 1024);
    for end in [&pair.0, &pair.1] {
        let socket = socket2::SockRef::from(end);
        if socket
            .send_buffer_size()
            .is_ok_and(|size| size < 2 * target)
        {
            let _ = socket.set_send_buffer_size(target);
        }
    }
    Ok(pair)
}

// Absolute deadline even if a worker dribbles bytes to reset a socket timeout.
fn remaining(until: Instant) -> Result<Duration> {
    until
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| "plugin timeout".into())
}

// Send the fixed prefix and large payload together without copying pixels.
// Partial writes can stop on either side of the record boundary.
fn send(socket: &mut UnixStream, prefix: &[u8], data: &[u8], until: Instant) -> Result<()> {
    let mut parts = [IoSlice::new(prefix), IoSlice::new(data)];
    let mut rest = &mut parts[..];
    while !rest.is_empty() {
        socket.set_write_timeout(Some(remaining(until)?))?;
        let n = socket.write_vectored(rest)?;
        if n == 0 {
            return Err("native plugin worker disconnected".into());
        }
        IoSlice::advance_slices(&mut rest, n);
    }
    Ok(())
}

fn receive(socket: &mut UnixStream, mut bytes: &mut [u8], until: Instant) -> Result<()> {
    while !bytes.is_empty() {
        socket.set_read_timeout(Some(remaining(until)?))?;
        let n = socket.read(bytes)?;
        if n == 0 {
            return Err("native plugin worker disconnected".into());
        }
        bytes = &mut bytes[n..];
    }
    Ok(())
}

// M7FrameMeta has no padding or pointers. The worker is this exact executable.
fn metadata(meta: &mut FrameMeta) -> &mut [u8] {
    const {
        assert!(size_of::<FrameMeta>() == 56);
    }
    // SAFETY: the repr(C) record consists entirely of initialized integers,
    // which accept every bit pattern. A mutable borrow lasts one transfer.
    unsafe { std::slice::from_raw_parts_mut(std::ptr::from_mut(meta).cast(), 56) }
}

impl Filter {
    pub(crate) fn open(image: Image, config: Config, mode: Mode, profile: Profile) -> Result<Self> {
        let permissions = super::LOCAL
            .get()
            .ok_or("local filters not enabled for this command")?;
        let bytes = profile.size(mode);
        // The identity and sealed executable come from the same rechecked
        // installation. Never apply the legacy loader's guest or GPU options.
        if let Some(owner) = image.sdk_owner() {
            let (socket, worker) = frame_sockets(bytes)?;
            let process = vibeshine_sdk_sandbox::Sandbox::new(owner, image.bytes()).spawn(
                OwnedFd::from(worker.try_clone()?).into(),
                OwnedFd::from(worker).into(),
            )?;
            let mut filter = Self {
                child: Process::Sdk(process),
                socket,
                output: vec![0; bytes],
            };
            let options = serde_json::to_vec(&serde_json::json!({
                "contract": "video-filter-worker/1", "id": owner, "settings": config,
                "width": mode.width, "height": mode.height, "fps": mode.fps,
                "format": profile.0 as u32, "hdr": profile.1, "bytes": filter.output.len()
            }))?;
            let until = Instant::now() + Duration::from_secs(4);
            send(
                &mut filter.socket,
                &(options.len() as u32).to_le_bytes(),
                &options,
                until,
            )?;
            let mut hello = [0; 8];
            receive(&mut filter.socket, &mut hello, until)?;
            if &hello != b"M7FILT01" {
                return Err("incompatible SDK filter worker".into());
            }
            if let Process::Sdk(process) = &filter.child {
                process.confirm();
            }
            eprintln!("[plugins] {owner}: independent SDK User worker, no additional grants");
            return Ok(filter);
        }
        let gpu = &permissions.gpu;
        render_node(gpu)?;
        let guest = permissions.guest;
        if guest == Some(-1) {
            return Err("plugin guest administrator namespace unavailable".into());
        }
        let options = serde_json::to_vec(&(
            image.id(),
            config,
            [
                mode.width,
                mode.height,
                mode.fps as u32,
                profile.0 as u32,
                u32::from(profile.1),
            ],
            gpu,
        ))?;
        let (socket, worker) = frame_sockets(bytes)?;
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg("--native-filter-worker")
            .env_clear()
            .current_dir("/")
            .stdin(OwnedFd::from(worker))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let parent = std::process::id();
        // SAFETY: use only async-signal-safe syscalls in the child. A guest
        // receives UID 0 only inside its private user namespace.
        unsafe {
            command.pre_exec(move || {
                if let Some(fd) = guest
                    && libc::setns(fd, libc::CLONE_NEWUSER) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                    || libc::getppid() as u32 != parent
                {
                    return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        let mut filter = Self {
            child: Process::Library(child),
            socket,
            output: vec![0; bytes],
        };
        let until = Instant::now() + Duration::from_secs(4);
        for blob in [options.as_slice(), image.bytes()] {
            send(
                &mut filter.socket,
                &(blob.len() as u32).to_ne_bytes(),
                blob,
                until,
            )?;
        }
        let mut status = [0];
        receive(&mut filter.socket, &mut status, until)?;
        match status[0] {
            0 => Ok(filter),
            1 => Err("could not establish native plugin restrictions".into()),
            2 => Err("native plugin or dependency could not be loaded in the sandbox".into()),
            3 => Err("incompatible native filter ABI or identity".into()),
            _ => Err("native filter rejected the session".into()),
        }
    }

    pub(crate) fn apply(&mut self, data: &mut Vec<u8>, mut meta: FrameMeta) -> Result<()> {
        if self.output.len() != data.len() {
            return Err("invalid native filter frame size".into());
        }
        let until = Instant::now() + Duration::from_millis(250);
        send(&mut self.socket, metadata(&mut meta), data, until)?;
        receive(&mut self.socket, &mut self.output, until)?;
        std::mem::swap(data, &mut self.output);
        Ok(())
    }
}

impl Drop for Filter {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
        let until = Instant::now() + Duration::from_millis(50);
        let child = match &mut self.child {
            Process::Library(child) => child,
            Process::Sdk(process) => {
                process.retire_by(false, until);
                return;
            }
        };
        while Instant::now() < until {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn read(socket: &mut UnixStream, limit: usize) -> Result<Vec<u8>> {
    let mut len = [0; 4];
    socket.read_exact(&mut len)?;
    let size = u32::from_ne_bytes(len) as usize;
    if size > limit {
        return Err("bad worker payload".into());
    }
    let mut data = vec![0; size];
    socket.read_exact(&mut data)?;
    Ok(data)
}

pub(crate) fn serve() -> Result<()> {
    // SAFETY: fresh single-use process. Reserve only standard descriptors.
    // stdin is the private full-duplex socket supplied by the parent.
    if unsafe { libc::close_range(3, u32::MAX, 0) } != 0 {
        return Err("cannot close inherited handles".into());
    }
    let mut domain = 0i32;
    let mut length = size_of::<i32>() as libc::socklen_t;
    // SAFETY: verify that fd 0 is a live Unix socket before taking ownership.
    if unsafe {
        libc::getsockopt(
            0,
            libc::SOL_SOCKET,
            libc::SO_DOMAIN,
            std::ptr::from_mut(&mut domain).cast(),
            &mut length,
        )
    } != 0
        || domain != libc::AF_UNIX
    {
        return Err("missing plugin worker transport".into());
    }
    let mut socket = unsafe { UnixStream::from_raw_fd(0) };
    let (id, config, params, pci): (String, Config, [u32; 5], String) =
        serde_json::from_slice(&read(&mut socket, 64 * 1024)?)?;
    let [width, height, fps, format, hdr] = params;
    let mode = Mode::parse(&format!("{width}x{height}x{fps}"))?;
    let mut frame = vec![0; Profile(format as i32, hdr != 0).size(mode)];
    let node = render_node(&pci)?;
    let id = CString::new(id)?;
    // SAFETY: no user-derived path is passed to the dynamic linker.
    let raw = unsafe {
        libc::memfd_create(
            c"m7-native".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if raw < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut file = unsafe { File::from_raw_fd(raw) };
    file.write_all(&read(&mut socket, super::local::MAX_IMAGE)?)?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } != 0 {
        return Err("failed to seal native image".into());
    }
    let path = CString::new(format!("/proc/self/fd/{raw}"))?;
    // SAFETY: the worker applies the chosen policy before loading the library.
    // All open arguments are borrowed only for this call.
    let status = with_settings(&config, |settings| unsafe {
        m7_worker_open(
            path.as_ptr(),
            id.as_ptr(),
            settings,
            params.as_ptr(),
            node.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()),
        )
    })?;
    socket.write_all(&[status.unsigned_abs() as u8])?;
    if status != 0 {
        return Err("worker startup failed".into());
    }
    let mut meta = FrameMeta::default();
    while socket.read_exact(metadata(&mut meta)).is_ok() && socket.read_exact(&mut frame).is_ok() {
        // SAFETY: the child owns the whole frame and live ABI instance.
        if unsafe { m7_worker_filter(frame.as_mut_ptr(), frame.len(), &meta) } != 0
            || socket.write_all(&frame).is_err()
        {
            break;
        }
    }
    unsafe { m7_worker_close() };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_transfer_preserves_prefix_and_partial_payloads() -> Result<()> {
        let (mut host, mut worker) = UnixStream::pair()?;
        let until = Instant::now() + Duration::from_secs(5);
        let input = vec![0x39; 2 * 1024 * 1024];
        let mut output = vec![0; input.len()];
        let handle = std::thread::spawn(move || -> Result<()> {
            let mut prefix = [0; 56];
            worker.read_exact(&mut prefix)?;
            assert_eq!(prefix, [0xa5; 56]);
            let mut frame = vec![0; 2 * 1024 * 1024];
            for part in frame.chunks_mut(8191) {
                worker.read_exact(part)?;
            }
            worker.write_all(&frame)?;
            Ok(())
        });
        send(&mut host, &[0xa5; 56], &input, until)?;
        receive(&mut host, &mut output, until)?;
        handle.join().unwrap()?;
        assert_eq!(input, output);
        Ok(())
    }

    #[test]
    fn frame_transfer_rejects_expired_deadlines_and_incomplete_replies() -> Result<()> {
        let (mut host, mut worker) = UnixStream::pair()?;
        let expired = Instant::now() - Duration::from_secs(1);
        assert!(send(&mut host, &[1], &[2], expired).is_err());
        assert!(receive(&mut host, &mut [0], expired).is_err());
        worker.write_all(&[3])?;
        drop(worker);
        let mut reply = [0; 2];
        assert!(
            receive(
                &mut host,
                &mut reply,
                Instant::now() + Duration::from_secs(1)
            )
            .is_err()
        );
        Ok(())
    }
}
