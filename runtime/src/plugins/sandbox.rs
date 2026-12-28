//! Local filters are independent of the core plugin Diagnostics setting.
//! Executable packages use the SDK. The legacy loader applies Landlock and
//! seccomp before any library constructor.
use std::env;

unsafe extern "C" {
    fn m7_create_guest() -> i32;
}

// The FD is held until this one-session backend exits. Only the native
// worker may join the namespace. A failed request never falls back to host UID.
struct LocalPermissions {
    guest: Option<i32>,
    gpu: String,
}

static LOCAL: std::sync::OnceLock<LocalPermissions> = std::sync::OnceLock::new();

fn prepare_guest() -> i32 {
    if let Some(fd) = env::var_os("M7_PLUGIN_USERNS_FD") {
        let Some(fd) = fd
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|fd| *fd >= 3)
        else {
            return -1;
        };
        // SAFETY: this is the launcher's namespace descriptor inherited at exec.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return -1;
        }
        return fd;
    }
    // SAFETY: the helper forks and reaps a trusted mapping process during
    // startup. It returns a CLOEXEC fd or -1.
    unsafe { m7_create_guest() }
}

pub(super) fn prepare_local(args: &[&str]) {
    let flags = match args {
        ["stream", _, _, flags @ ..] | ["video-fixture", _, flags @ ..] => flags,
        _ => return,
    };
    if flags.contains(&"--managed-plugins") {
        prepare_managed();
    }
}

pub(super) fn prepare_managed() {
    LOCAL.get_or_init(|| LocalPermissions {
        guest: (env::var("M7_PLUGIN_GUEST_ADMIN").as_deref() == Ok("on")).then(prepare_guest),
        gpu: env::var("M7_PLUGIN_GPU").unwrap_or_default(),
    });
}

pub(crate) use streaming_plugins::local;
pub(crate) mod worker;
