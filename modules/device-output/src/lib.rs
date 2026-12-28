//! Host device-output providers selected from operator-pinned SDK releases.
#[cfg(feature = "host")]
use streaming_updates::{Module, TARGET, library_format};

#[cfg(feature = "host")]
pub const POINTER: Module = Module {
    id: "host.pointer",
    contract: "pointer-output/1",
    bundled: env!("CARGO_PKG_VERSION"),
    target: TARGET,
    limit: 16 << 20,
    validate: library_format,
};

#[cfg(any(windows, all(test, target_os = "linux")))]
#[cfg(feature = "host")]
pub const VHF: Module = Module {
    id: "host.vhf",
    contract: "vhf-port/1",
    ..POINTER
};
// Shared contact records never cross the dynamic boundary in their Rust layout.
mod contact;
pub use contact::{Contact, Phase, Sample, Tool};
#[cfg(any(windows, target_os = "linux"))]
mod abi;
#[cfg(all(feature = "host", any(windows, target_os = "linux")))]
pub use abi::Pointer;
#[cfg(any(windows, target_os = "linux"))]
pub use abi::Request;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
pub mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
pub mod platform;
#[cfg(any(windows, all(test, target_os = "linux")))]
#[cfg(feature = "host")]
pub mod vhf;

#[cfg(any(windows, target_os = "linux"))]
#[cfg(feature = "host")]
pub mod desktop;
#[cfg(any(windows, target_os = "linux"))]
#[cfg(feature = "host")]
pub use desktop::DESKTOP;
