//! A read-only hint from the outer stream, scoped to this launch. SDL still
//! owns delivery, allowing desktop mappers and panels to see the transition.
#[cfg(windows)]
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::atomic::{AtomicU64, Ordering},
};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{
    FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
};

#[cfg(windows)]
pub(super) struct PointerMode(MEMORY_MAPPED_VIEW_ADDRESS);

#[cfg(windows)]
impl PointerMode {
    pub(super) fn open(id: [u8; 8]) -> Option<Self> {
        let name: Vec<_> = format!("Local\\Amaterasu.Pointer.v1.{}\0", hex::encode(id))
            .encode_utf16()
            .collect();
        // SAFETY: terminated name, read-only, non-inheritable. A missing
        // mapping on older hosts leaves the configured viewer mode intact.
        let raw = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr()) };
        if !raw.is_null() {
            // SAFETY: the opened handle is ours. The view retains the section
            // after this handle closes and Drop releases it once.
            let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
            let view = unsafe { MapViewOfFile(handle.as_raw_handle(), FILE_MAP_READ, 0, 0, 8) };
            if !view.Value.is_null() {
                println!("[input] Following launcher mouse mode");
                return Some(Self(view));
            }
        }
        println!("[input] No launcher mouse mode signal, keeping configured mode");
        None
    }

    pub(super) fn position(&self, size: (u32, u32)) -> Option<(i32, i32)> {
        // SAFETY: the view is page-aligned, covers eight bytes, remains
        // mapped for this call and the host writes only whole atomic words.
        let word = unsafe { &*self.0.Value.cast::<AtomicU64>() }.load(Ordering::Acquire);
        position(word, size)
    }
}

#[cfg(windows)]
impl Drop for PointerMode {
    fn drop(&mut self) {
        // SAFETY: this capture owns the view exclusively.
        unsafe { UnmapViewOfFile(self.0) };
    }
}

fn position(word: u64, (width, height): (u32, u32)) -> Option<(i32, i32)> {
    let pixel = |n: u16, size: u32| {
        ((u64::from(n) * u64::from(size.saturating_sub(1)) + 32767) / 65535) as i32
    };
    (word >> 32 == 1).then(|| {
        (
            pixel((word >> 16) as u16, width),
            pixel(word as u16, height),
        )
    })
}

#[test]
fn relative_and_absolute_origin_are_distinct_and_edges_reach_the_last_pixel() {
    let size = (1280, 720);
    assert_eq!(position(0, size), None);
    assert_eq!(position(1 << 32, size), Some((0, 0)));
    assert_eq!(position(0x1_ffff_8000, size), Some((1279, 360)));
    assert_eq!(position(0x1_0000_ffff, size), Some((0, 719)));
}
