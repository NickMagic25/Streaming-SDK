//! The native contract (runtime/native/sdl_surface.h) and the CoreVideo calls
//! needed to build synthetic pixel buffers.
use sdl3::sys::{rect::SDL_FRect, render::SDL_Renderer};
use std::ffi::{c_char, c_void};

pub const OK: i32 = 0;
pub const NO_PASS: i32 = 1;
pub const SETUP: i32 = -1;
pub const FORMAT: i32 = -2;
pub const IMPORT: i32 = -3;
pub const BUSY: i32 = -4;
pub const STATE: i32 = -5;
pub const METADATA: i32 = -16;

pub fn status_name(status: i32) -> &'static str {
    match status {
        OK => "OK",
        NO_PASS => "NO_PASS",
        SETUP => "SETUP",
        FORMAT => "FORMAT",
        IMPORT => "IMPORT",
        BUSY => "BUSY",
        STATE => "STATE",
        METADATA => "METADATA",
        _ => "?",
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Colour {
    pub matrix: i32,
    pub full_range: i32,
}

#[repr(C)]
pub struct MlSurface {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Counts {
    pub imported: u64,
    pub import_failed: u64,
    pub cap_timeouts: u64,
    pub drawn: u64,
    pub redrawn: u64,
    pub no_pass: u64,
    pub textures_created: u64,
    pub textures_destroyed: u64,
    pub owners_created: u64,
    pub owners_destroyed: u64,
    pub peak_live: u64,
}

unsafe extern "C" {
    pub fn ml_surface_open(
        renderer: *mut SDL_Renderer,
        width: u32,
        height: u32,
        linear: i32,
        out: *mut *mut MlSurface,
    ) -> i32;
    pub fn ml_surface_import(
        ctx: *mut c_void,
        pixel_buffer: *mut c_void,
        colour: *const Colour,
    ) -> i32;
    pub fn ml_surface_draw(
        surface: *mut MlSurface,
        renderer: *mut SDL_Renderer,
        dst: *const SDL_FRect,
    ) -> i32;
    pub fn ml_surface_redraw(
        surface: *mut MlSurface,
        renderer: *mut SDL_Renderer,
        dst: *const SDL_FRect,
    ) -> i32;
    pub fn ml_surface_reset(surface: *mut MlSurface);
    pub fn ml_surface_close(surface: *mut MlSurface);
    pub fn ml_surface_error(surface: *const MlSurface) -> *const c_char;
    pub fn ml_surface_counts(out: *mut Counts);
    pub fn ml_surface_drain(timeout_ms: u32) -> u64;
}

pub fn counts() -> Counts {
    let mut counts = Counts::default();
    unsafe { ml_surface_counts(&mut counts) };
    counts
}

pub const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

pub type CfRef = *const c_void;

#[repr(C)]
pub struct DictionaryCallbacks {
    _opaque: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFTypeDictionaryKeyCallBacks: DictionaryCallbacks;
    pub static kCFTypeDictionaryValueCallBacks: DictionaryCallbacks;
    pub fn CFDictionaryCreate(
        allocator: CfRef,
        keys: *const CfRef,
        values: *const CfRef,
        count: isize,
        key_callbacks: *const DictionaryCallbacks,
        value_callbacks: *const DictionaryCallbacks,
    ) -> CfRef;
    pub fn CFNumberCreate(allocator: CfRef, kind: isize, value: *const c_void) -> CfRef;
    pub fn CFRelease(object: CfRef);
    pub fn CFGetRetainCount(object: CfRef) -> isize;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    pub static kCVPixelBufferIOSurfacePropertiesKey: CfRef;
    pub static kCVPixelBufferPixelFormatTypeKey: CfRef;
    pub static kCVPixelBufferWidthKey: CfRef;
    pub static kCVPixelBufferHeightKey: CfRef;
    pub static kCVPixelBufferPoolMinimumBufferCountKey: CfRef;
    pub static kCVPixelBufferPoolAllocationThresholdKey: CfRef;
    pub fn CVPixelBufferCreate(
        allocator: CfRef,
        width: usize,
        height: usize,
        format: u32,
        attributes: CfRef,
        out: *mut *mut c_void,
    ) -> i32;
    pub fn CVPixelBufferPoolCreate(
        allocator: CfRef,
        pool_attributes: CfRef,
        buffer_attributes: CfRef,
        out: *mut *mut c_void,
    ) -> i32;
    pub fn CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(
        allocator: CfRef,
        pool: *mut c_void,
        aux: CfRef,
        out: *mut *mut c_void,
    ) -> i32;
    pub fn CVPixelBufferLockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
    pub fn CVPixelBufferUnlockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
    pub fn CVPixelBufferGetBaseAddressOfPlane(buffer: *mut c_void, plane: usize) -> *mut u8;
    pub fn CVPixelBufferGetBytesPerRowOfPlane(buffer: *mut c_void, plane: usize) -> usize;
    pub fn CVPixelBufferGetIOSurface(buffer: *mut c_void) -> *const c_void;
}

unsafe extern "C" {
    pub fn sel_registerName(name: *const c_char) -> *const c_void;
    pub fn objc_msgSend();
    pub fn objc_autoreleasePoolPush() -> *mut c_void;
    pub fn objc_autoreleasePoolPop(pool: *mut c_void);
}

/// Autoreleased references die here, so lifetime checks do not depend on when
/// the caller's pool drains.
pub fn pooled<T>(body: impl FnOnce() -> T) -> T {
    let pool = unsafe { objc_autoreleasePoolPush() };
    let value = body();
    unsafe { objc_autoreleasePoolPop(pool) };
    value
}

/// A CAMetalLayer without a device has no drawable, so SDL has no render pass.
/// A minimised window does not cause that here.
pub struct NoDrawable {
    layer: *mut c_void,
    device: *mut c_void,
}

impl NoDrawable {
    pub fn new(layer: *mut c_void) -> NoDrawable {
        type Get = unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void;
        let send = objc_msgSend as unsafe extern "C" fn();
        // SAFETY: `device` takes no arguments; the renderer keeps the device alive.
        let device = pooled(|| unsafe {
            std::mem::transmute::<unsafe extern "C" fn(), Get>(send)(
                layer,
                sel_registerName(c"device".as_ptr()),
            )
        });
        set_device(layer, std::ptr::null_mut());
        NoDrawable { layer, device }
    }
}

fn set_device(layer: *mut c_void, device: *mut c_void) {
    type Set = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void);
    let send = objc_msgSend as unsafe extern "C" fn();
    // SAFETY: `setDevice:` takes an MTLDevice or nil.
    pooled(|| unsafe {
        std::mem::transmute::<unsafe extern "C" fn(), Set>(send)(
            layer,
            sel_registerName(c"setDevice:".as_ptr()),
            device,
        )
    });
}

impl Drop for NoDrawable {
    fn drop(&mut self) {
        set_device(self.layer, self.device);
    }
}
