//! Select the signed playback policy once for all input threads. The host
//! remains responsible for device ownership, focus, stop events and grants.
mod abi;
mod bundled;
use abi::Table;
pub use abi::{Frame, Motion, Motors};
use std::sync::OnceLock;
use streaming_updates::{Module, TARGET};

pub const MODULE: Module = Module {
    id: "client.input-policy",
    target: TARGET,
    contract: "client-input-policy/1",
    bundled: env!("CARGO_PKG_VERSION"),
    limit: 16 << 20,
    validate: streaming_updates::library_format,
};

// Keep the library alive for as long as any thread can use the table.
static ACTIVE: OnceLock<Option<(Table, libloading::Library)>> = OnceLock::new();

/// Pin the bundled policy for an isolated player before opening its devices.
/// A previously loaded native table cannot be revoked while threads use it.
/// Return false if initializing the current process in isolation is no longer safe.
pub fn prepare_bundled() -> bool {
    ACTIVE.get_or_init(|| None).is_none()
}

#[allow(unsafe_code)]
fn load() -> streaming_updates::Result<Option<(Table, libloading::Library)>> {
    let Some(selection) = streaming_updates::selected(&MODULE)? else {
        return Ok(None);
    };
    // SAFETY: the operator-pinned native publisher supplies the authenticated
    // library and C ABI. The entry point returns a static immutable table with
    // at least a two-u32 header. Check it before copying the complete v1 prefix.
    unsafe {
        let library = libloading::Library::new(selection.path)?;
        let entry =
            library.get::<unsafe extern "C" fn() -> *const Table>(b"streaming_input_policy_v1")?;
        let table = entry();
        if table.is_null()
            || !table.is_aligned()
            || std::ptr::addr_of!((*table).version).read() != 1
            || std::ptr::addr_of!((*table).size).read() < size_of::<Table>() as u32
        {
            return Err("incompatible input policy header".into());
        }
        let table = table.read();
        if table.disconnect.is_none()
            || table.controller.is_none()
            || table.shortcut.is_none()
            || table.button.is_none()
            || table.wheel.is_none()
            || table.motors.is_none()
            || table.waveform.is_none()
        {
            return Err("incomplete input policy".into());
        }
        Ok(Some((table, library)))
    }
}

/// Resolve and pin native code before any controller starts sending feedback.
pub fn prepare() {
    let _ = active();
}

fn active() -> Option<&'static Table> {
    ACTIVE
        .get_or_init(|| {
            load().unwrap_or_else(|error| {
                eprintln!("client.input-policy unavailable ({error}), using bundled behavior");
                None
            })
        })
        .as_ref()
        .map(|(table, _)| table)
}

pub fn disconnect(buttons: u32) -> bool {
    active()
        .and_then(|t| t.disconnect)
        .unwrap_or(bundled::disconnect)(buttons)
        != 0
}

pub fn controller(frame: Frame) -> Motion {
    let Some(route) = active().and_then(|t| t.controller) else {
        return bundled::controller(frame);
    };
    let out = route(frame);
    if [out.hold, out.mouse, out.left, out.right, out.stats]
        .iter()
        .any(|&b| b > 1)
        || (frame.enabled == 0 && (out.mouse != 0 || out.hold != 0))
    {
        return bundled::controller(frame);
    }
    out
}

pub fn shortcut(key: i32) -> Option<u8> {
    match active()
        .and_then(|t| t.shortcut)
        .unwrap_or(bundled::shortcut)(key)
    {
        k @ (b'z' | b'x' | b'd' | b'm' | b'c' | b'l' | b'k' | b'v') => Some(k),
        _ => None,
    }
}

pub fn button(which: u8, swap: bool) -> Option<u8> {
    match active().and_then(|t| t.button).unwrap_or(bundled::button)(which, swap.into()) {
        b @ 1..=5 => Some(b),
        _ => None,
    }
}

pub fn wheel(value: i32, reverse: bool) -> i32 {
    i32::from(active().and_then(|t| t.wheel).unwrap_or(bundled::wheel)(
        value,
        reverse.into(),
    ))
}

pub fn motors(kind: u32, low: u16, high: u16, duration_ms: u16) -> Motors {
    // Stops bypass the provider, and local effects can never outlive the
    // original request or the viewer's safety cap.
    if low == 0 && high == 0 {
        return bundled::motors(kind, low, high, duration_ms);
    }
    let mut output =
        active().and_then(|t| t.motors).unwrap_or(bundled::motors)(kind, low, high, duration_ms);
    if low == 0 {
        output.low = 0;
    }
    if high == 0 {
        output.high = 0;
    }
    output.duration_ms = output.duration_ms.min(duration_ms).min(250);
    output
}

/// Transform a validated stereo PCM block before either the app or the
/// native controller queues it. The original packet is never modified.
/// A silent channel stays silent, including on a complete actuator stop.
pub fn waveform<'a>(sequence: u32, samples: &'a [u8], scratch: &'a mut [u8]) -> &'a [u8] {
    let Some(map) = active().and_then(|t| t.waveform) else {
        return samples;
    };
    let Some(out) = scratch.get_mut(..samples.len()) else {
        return samples;
    };
    if !samples.len().is_multiple_of(4) || samples.len() / 4 > u16::MAX as usize {
        return samples;
    }
    for (index, (src, dst)) in samples
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0)
        .enumerate()
    {
        let input = u32::from_le_bytes(*src);
        let mut result = if input == 0 {
            0
        } else {
            map(sequence, index as u16, input)
        };
        if input & 0xffff == 0 {
            result &= 0xffff0000;
        }
        if input >> 16 == 0 {
            result &= 0xffff;
        }
        *dst = result.to_le_bytes();
    }
    out
}

#[test]
fn bundled_selection_cannot_be_replaced_by_later_preparation() {
    assert!(prepare_bundled());
    prepare();
    assert!(active().is_none());
    assert!(prepare_bundled());
    assert!(disconnect(0x330));
    assert_eq!(shortcut(i32::from(b'z')), Some(b'z'));
}
