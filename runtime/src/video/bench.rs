//! Local VideoToolbox benchmark. All four variants share the decoder, SDL window and pacing.
use super::*;
use sdl3::{rect::Rect, render::FRect, sys::render as raw};
use serde_json::{Value, json};

// Mirrors M7Bench in modules/client/decoder.c.
#[repr(C)]
#[derive(Clone, Copy)]
struct Native {
    stage: i32,
    timers: i32,
    source_format: i32,
    output_format: i32,
    source_stride: [i32; 4],
    alloc: [u64; 2],
    copy: [u64; 2],
    send: [u64; 2],
    receive: [u64; 2],
    download: [u64; 2],
    export: [u64; 2],
    hardware_frames: u64,
    download_buffers: u64,
    download_data: *const u8,
}
const FULL: i32 = 0;
const NO_DOWNLOAD: i32 = 1;

unsafe extern "C" {
    static mut ml_bench: Native;
    fn ml_bench_format(format: i32) -> *const c_char;
    fn clock_gettime_nsec_np(clock: i32) -> u64;
    fn proc_listallpids(buffer: *mut c_void, size: i32) -> i32;
    fn proc_name(pid: i32, buffer: *mut c_void, size: u32) -> i32;
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut c_void) -> i32;
    fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
    fn ml_bench_watch_drawables(layer: *mut c_void);
    fn ml_bench_drawable_count() -> u64;
    fn ml_bench_drawables(first: u64, count: u64, out: *mut [u64; 3], handled: *mut u64) -> u64;
    fn ml_bench_schedule(kind: i32, period_ns: u64, work_ns: u64) -> i32;
    fn ml_bench_qos() -> i32;
    fn ml_bench_wait_until(uptime_ns: u64, spin_ns: u64);
    fn _dyld_image_count() -> u32;
    fn _dyld_get_image_name(index: u32) -> *const c_char;
}

fn native() -> Native {
    // SAFETY: only the benchmark thread touches the decoder and this state.
    unsafe { std::ptr::addr_of!(ml_bench).read() }
}
fn edit(change: impl FnOnce(&mut Native)) {
    // SAFETY: as above; no other reference exists during the closure.
    unsafe { change(&mut *std::ptr::addr_of_mut!(ml_bench)) }
}
fn clear_times() {
    edit(|n| {
        for t in [
            &mut n.alloc,
            &mut n.copy,
            &mut n.send,
            &mut n.receive,
            &mut n.download,
            &mut n.export,
        ] {
            *t = [0; 2];
        }
    });
}
// {wall, thread CPU} ns, on the same clocks as the C side.
fn now() -> [u64; 2] {
    const UPTIME_RAW: i32 = 8;
    const THREAD_CPUTIME: i32 = 16;
    // SAFETY: both are valid macOS clock IDs.
    unsafe {
        let cpu = if native().timers == 1 {
            clock_gettime_nsec_np(THREAD_CPUTIME)
        } else {
            0
        };
        [clock_gettime_nsec_np(UPTIME_RAW), cpu]
    }
}

const SPIN_NS: u64 = 300_000;
fn wait_until(ns: u64, precise: bool) {
    let t = now()[0];
    if t < ns {
        if precise {
            // SAFETY: plain clock wait.
            unsafe { ml_bench_wait_until(ns, SPIN_NS) }
        } else {
            thread::sleep(Duration::from_nanos(ns - t));
        }
    }
}
fn drawables(first: u64, count: u64) -> (Vec<[u64; 3]>, u64, u64) {
    let mut rows = vec![[0; 3]; count as usize];
    let mut handled = 0;
    // SAFETY: rows has count writable entries. The native callback publishes timestamps atomically.
    let missing = unsafe { ml_bench_drawables(first, count, rows.as_mut_ptr(), &mut handled) };
    (rows, handled, missing)
}

const COLUMNS: [&str; 24] = [
    "release_late_ns",
    "backlog",
    "alloc_wall",
    "alloc_cpu",
    "memcpy_wall",
    "memcpy_cpu",
    "send_wall",
    "send_cpu",
    "receive_wall",
    "receive_cpu",
    "download_wall",
    "download_cpu",
    "export_wall",
    "export_cpu",
    "update_wall",
    "update_cpu",
    "draw_wall",
    "draw_cpu",
    "present_wall",
    "present_cpu",
    "frame_wall",
    "frame_cpu",
    "present_late_ns",
    "unit_bytes",
];
const IMPORT_COLUMNS: [&str; 2] = ["import_wall", "import_cpu"];
type Row = [i64; COLUMNS.len() + IMPORT_COLUMNS.len()];

fn row(
    release_late: i64,
    backlog: i64,
    begin: [u64; 2],
    present_late: i64,
    bytes: usize,
    render: &[[u64; 2]; 4],
) -> Row {
    let end = now();
    let n = native();
    let mut out = [0; COLUMNS.len() + IMPORT_COLUMNS.len()];
    out[0] = release_late;
    out[1] = backlog;
    let pairs = [
        n.alloc,
        n.copy,
        n.send,
        n.receive,
        n.download,
        n.export,
        render[0],
        render[1],
        render[2],
        [end[0] - begin[0], end[1] - begin[1]],
    ];
    for (i, pair) in pairs.iter().enumerate() {
        out[2 + 2 * i] = pair[0] as i64;
        out[3 + 2 * i] = pair[1] as i64;
    }
    out[22] = present_late;
    out[23] = bytes as i64;
    out[COLUMNS.len()..].copy_from_slice(&render[3].map(|ns| ns as i64));
    out
}

// proc_pid_rusage(RUSAGE_INFO_V6) from <sys/resource.h>. CPU times are Mach ticks.
fn usage(pid: i32) -> Option<Value> {
    let mut b = [0_u64; 64];
    // SAFETY: rusage_info_v6 is 464 bytes: a 16-byte UUID then u64 fields.
    if unsafe { proc_pid_rusage(pid, 6, b.as_mut_ptr().cast()) } != 0 {
        return None;
    }
    let f = |i: usize| b[2 + i];
    Some(json!({
        "pid": pid, "user_ticks": f(0), "system_ticks": f(1), "idle_wakeups": f(2),
        "interrupt_wakeups": f(3), "phys_footprint": f(7), "start_abstime": f(8),
        "instructions": f(29), "cycles": f(30), "billed_energy": f(31),
        "runnable_time": f(34), "pinstructions": f(38), "pcycles": f(39),
        "energy_nj": f(40), "penergy_nj": f(41),
    }))
}
fn snapshot() -> Value {
    let mut pids = vec![0_i32; 8192];
    // SAFETY: the buffer size is given in bytes.
    let count = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32) };
    let mut services = Vec::new();
    let mut denied = 0;
    for &pid in &pids[..count.max(0) as usize] {
        let mut name = [0_u8; 64];
        // SAFETY: proc_name writes at most the stated size.
        let len = unsafe { proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
        if &name[..len.max(0) as usize] == b"VTDecoderXPCService" {
            match usage(pid) {
                Some(v) => services.push(v),
                None => denied += 1,
            }
        }
    }
    json!({ "at_ns": now()[0], "player": usage(std::process::id() as i32),
            "vt_services": services, "vt_services_unreadable": denied })
}
fn images() -> Vec<String> {
    // SAFETY: names stay valid while the image is loaded; copied immediately.
    unsafe {
        (0.._dyld_image_count())
            .filter_map(|i| {
                let p = _dyld_get_image_name(i);
                (!p.is_null()).then(|| std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned())
            })
            .collect()
    }
}
fn format_name(format: i32) -> String {
    // SAFETY: FFmpeg returns a static string or NULL.
    let p = unsafe { ml_bench_format(format) };
    if p.is_null() {
        "none".into()
    } else {
        unsafe { std::ffi::CStr::from_ptr(p) }
            .to_string_lossy()
            .into_owned()
    }
}

struct Options<'a> {
    variant: &'a str,
    mode: Mode,
    profile: Profile,
    profile_name: &'a str,
    out: &'a str,
    frames: u32,
    warmup: u32,
    timers: i32,
    policy: DecoderPolicy,
    window: WindowMode,
    sched: i32,
    precise: bool,
    hold_us: u64,
    capture_rgb: Option<&'a str>,
    burn_us: u64,
}

fn options<'a>(flags: &[&'a str]) -> Result<Options<'a>> {
    let mut o = Options {
        variant: "",
        mode: Mode::default(),
        profile: Profile::H264,
        profile_name: "h264",
        out: "",
        frames: 1200,
        warmup: 120,
        timers: 1,
        policy: DecoderPolicy::Hardware,
        window: WindowMode::Borderless,
        sched: 0,
        precise: false,
        hold_us: 0,
        capture_rgb: None,
        burn_us: 0,
    };
    for flag in flags {
        let (key, value) = flag
            .split_once('=')
            .ok_or("bench-video flags are --name=value")?;
        match key {
            "--variant" => o.variant = value,
            "--mode" => o.mode = Mode::parse(value)?,
            "--profile" => {
                o.profile = Profile::parse(value).ok_or("unknown video profile")?;
                o.profile_name = value;
            }
            "--out" => o.out = value,
            "--frames" => o.frames = value.parse()?,
            "--warmup-frames" => o.warmup = value.parse()?,
            "--timers" => {
                o.timers = match value {
                    "on" => 1,
                    "reduced" => 2,
                    "off" => 0,
                    _ => return Err("--timers=on|reduced|off".into()),
                }
            }
            "--sched" => {
                o.sched = [
                    "default",
                    "interactive",
                    "utility",
                    "background",
                    "realtime",
                ]
                .iter()
                .position(|n| *n == value)
                .ok_or("unknown --sched")? as i32
            }
            "--wait" => {
                o.precise = match value {
                    "sleep" => false,
                    "precise" => true,
                    _ => return Err("--wait=sleep|precise".into()),
                }
            }
            "--capture-rgb" => o.capture_rgb = Some(value),
            "--burn-us" => o.burn_us = value.parse()?,
            "--hold-us" => o.hold_us = value.parse()?,
            "--decoder" => o.policy = DecoderPolicy::parse(value)?,
            "--window" => {
                o.window = match value {
                    "windowed" => WindowMode::Windowed,
                    "borderless" => WindowMode::Borderless,
                    _ => return Err("--window=windowed|borderless".into()),
                }
            }
            _ => return Err(format!("unknown bench-video flag {key}").into()),
        }
    }
    if !["X", "F", "Z", "M"].contains(&o.variant) || o.out.is_empty() {
        return Err("bench-video needs --variant=X|F|Z|M and --out=FILE".into());
    }
    if o.variant == "M" && !cfg!(feature = "bench-metal-direct") {
        return Err("variant M needs --features bench-metal-direct".into());
    }
    if o.policy != DecoderPolicy::Hardware || o.profile.ten() || o.profile.full() {
        return Err("bench-video needs 8-bit 4:2:0 hardware decode".into());
    }
    if o.warmup == 0 || o.frames == 0 || u64::from(o.warmup) + u64::from(o.frames) >= 200_000 {
        return Err("bench-video needs positive frame counts totaling under 200000".into());
    }
    if o.capture_rgb.is_some() && o.frames != 1 {
        return Err("--capture-rgb requires --frames=1".into());
    }
    Ok(o)
}

// The clip is preloaded; only this metadata changes between loops.
struct Clip {
    units: Vec<AccessUnit>,
    sent: u32,
    fps: u64,
}
impl Clip {
    fn load(path: &Path, o: &Options) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        let mut input = bytes.as_slice();
        let mut units = Vec::new();
        while let Some(mut unit) = read_fixture_unit(&mut input, units.len() as u32)? {
            unit.hdr = o.profile.1;
            units.push(unit);
        }
        units.first_mut().ok_or("empty clip")?.idr = true;
        Ok(Self {
            units,
            sent: 0,
            fps: o.mode.fps as u64,
        })
    }
    fn next(&mut self) -> &AccessUnit {
        let sequence = self.sent;
        self.sent += 1;
        let index = sequence as usize % self.units.len();
        let unit = &mut self.units[index];
        unit.sequence = sequence;
        unit.rtp = (u64::from(sequence) * 90_000 / self.fps) as u32;
        unit.source_us = u64::from(sequence) * 1_000_000 / self.fps;
        // SAFETY: monotonic clock with no preconditions.
        unit.reassembled_us = unsafe { ml_frame_clock() };
        unit
    }
}

struct Measured {
    rows: Vec<Row>,
    start: Value,
    end: Value,
    elapsed_ns: u64,
    units: u64,
    decoded: u64,
    submitted: u64,
    leases: (u64, u64),
    extra: Value,
}

fn schedule(o: &Options) -> Result<()> {
    let period = 1_000_000_000 / o.mode.fps as u64;
    // SAFETY: changes only the calling thread.
    let status = unsafe { ml_bench_schedule(o.sched, period, period / 2) };
    if status == 0 {
        Ok(())
    } else {
        Err(format!("--sched failed: {status}").into())
    }
}

#[cfg(feature = "bench-metal-direct")]
#[repr(C)]
struct Colour {
    matrix: i32,
    full_range: i32,
}

type ImportFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> i32;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SurfaceCounts {
    imported: u64,
    import_failed: u64,
    cap_timeouts: u64,
    drawn: u64,
    redrawn: u64,
    no_pass: u64,
    textures_created: u64,
    textures_destroyed: u64,
    owners_created: u64,
    owners_destroyed: u64,
    peak_live: u64,
}

#[cfg(feature = "bench-metal-direct")]
#[repr(C)]
#[derive(Default)]
struct MetalCounts {
    imported: u64,
    import_failed: u64,
    cap_timeouts: u64,
    drawn: u64,
    no_pass: u64,
    owners_created: u64,
    owners_destroyed: u64,
    peak_live: u64,
}

#[cfg(feature = "bench-metal-direct")]
#[repr(C)]
struct MetalRect {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
}

unsafe extern "C" {
    fn ml_decoder_receive_direct(
        decoder: *mut c_void,
        out: *mut u8,
        len: i32,
        meta: *mut FrameMeta,
        import: ImportFn,
        ctx: *mut c_void,
        direct: *mut i32,
        reason: *mut i32,
    ) -> i32;
    fn ml_surface_open(
        r: *mut raw::SDL_Renderer,
        w: u32,
        h: u32,
        linear: i32,
        out: *mut *mut c_void,
    ) -> i32;
    fn ml_surface_import(ctx: *mut c_void, pixel: *mut c_void, colour: *const c_void) -> i32;
    fn ml_surface_draw(ctx: *mut c_void, r: *mut raw::SDL_Renderer, dst: *const c_void) -> i32;
    fn ml_surface_close(ctx: *mut c_void);
    fn ml_surface_counts(out: *mut SurfaceCounts);
    fn ml_surface_drain(timeout_ms: u32) -> u64;
    fn CVPixelBufferGetPixelFormatType(pixel: *mut c_void) -> u32;
}

#[cfg(feature = "bench-metal-direct")]
unsafe extern "C" {
    fn ml_metal_open(
        r: *mut raw::SDL_Renderer,
        w: u32,
        h: u32,
        linear: i32,
        out: *mut *mut c_void,
    ) -> i32;
    fn ml_metal_import(ctx: *mut c_void, pixel: *mut c_void, full_range: i32) -> i32;
    fn ml_metal_draw(ctx: *mut c_void, r: *mut raw::SDL_Renderer, dst: *const MetalRect) -> i32;
    fn ml_metal_close(ctx: *mut c_void);
    fn ml_metal_counts(out: *mut MetalCounts);
    fn ml_metal_drain(timeout_ms: u32) -> u64;
}

#[derive(Clone, Copy)]
enum DirectKind {
    Sdl,
    #[cfg(feature = "bench-metal-direct")]
    Metal,
}

struct Direct {
    kind: DirectKind,
    ptr: *mut c_void,
    import_time: [u64; 2],
    pixel_format: u32,
}

fn fallback(reason: impl std::fmt::Display) -> Box<dyn std::error::Error + Send + Sync> {
    format!("bench-video fallback {reason}").into()
}

fn delta(begin: [u64; 2]) -> [u64; 2] {
    if native().timers == 0 {
        return [0; 2];
    }
    let end = now();
    [end[0] - begin[0], end[1] - begin[1]]
}

unsafe extern "C" fn import(ctx: *mut c_void, pixel: *mut c_void, colour: *const c_void) -> i32 {
    // SAFETY: called synchronously by the linked decoder with live arguments.
    let direct = unsafe { &mut *ctx.cast::<Direct>() };
    if direct.pixel_format == 0 {
        direct.pixel_format = unsafe { CVPixelBufferGetPixelFormatType(pixel) };
    }
    let begin = now();
    let status = unsafe {
        match direct.kind {
            DirectKind::Sdl => ml_surface_import(direct.ptr, pixel, colour),
            #[cfg(feature = "bench-metal-direct")]
            DirectKind::Metal => {
                // PR #2's reference shader implements BT.709 only.
                let colour = &*colour.cast::<Colour>();
                if matches!(colour.matrix, 1 | 2) {
                    ml_metal_import(direct.ptr, pixel, colour.full_range)
                } else {
                    -16
                }
            }
        }
    };
    direct.import_time = delta(begin);
    status
}

impl Direct {
    fn open(kind: DirectKind, canvas: &Canvas<Window>, mode: Mode) -> Result<Self> {
        let mut ptr = std::ptr::null_mut();
        let status = unsafe {
            match kind {
                DirectKind::Sdl => {
                    ml_surface_open(canvas.raw(), mode.width, mode.height, 0, &mut ptr)
                }
                #[cfg(feature = "bench-metal-direct")]
                DirectKind::Metal => {
                    ml_metal_open(canvas.raw(), mode.width, mode.height, 0, &mut ptr)
                }
            }
        };
        if status != 0 || ptr.is_null() {
            return Err(fallback(format!("setup status={status}")));
        }
        Ok(Self {
            kind,
            ptr,
            import_time: [0; 2],
            pixel_format: 0,
        })
    }

    fn receive(&mut self, decoder: &mut Decoder, frame: &mut Frame, sequence: u32) -> Result<()> {
        let DecoderHandle::Linked(handle, _) = decoder.handle else {
            return Err(fallback("expected the linked decoder"));
        };
        let (mut direct, mut reason) = (0, 0);
        let received = unsafe {
            ml_decoder_receive_direct(
                handle.as_ptr(),
                frame.0.as_mut_ptr(),
                frame.0.len() as i32,
                &mut frame.1,
                import,
                (self as *mut Direct).cast(),
                &mut direct,
                &mut reason,
            )
        };
        if received != frame.0.len() as i32 || direct != 1 {
            return Err(fallback(format!(
                "frame={sequence} import_status={reason} received={received} direct={direct}"
            )));
        }
        Ok(())
    }

    fn draw(&self, canvas: &Canvas<Window>, dst: FRect) -> Result<()> {
        let status = unsafe {
            match self.kind {
                DirectKind::Sdl => ml_surface_draw(
                    self.ptr,
                    canvas.raw(),
                    std::ptr::from_ref(&dst.to_ll()).cast(),
                ),
                #[cfg(feature = "bench-metal-direct")]
                DirectKind::Metal => ml_metal_draw(
                    self.ptr,
                    canvas.raw(),
                    &MetalRect {
                        x: dst.x as i32,
                        y: dst.y as i32,
                        w: dst.w as u32,
                        h: dst.h as u32,
                    },
                ),
            }
        };
        if status != 0 {
            return Err(fallback(format!("draw status={status}")));
        }
        Ok(())
    }

    fn counts(kind: DirectKind) -> SurfaceCounts {
        unsafe {
            match kind {
                DirectKind::Sdl => {
                    let mut counts = SurfaceCounts::default();
                    ml_surface_counts(&mut counts);
                    counts
                }
                #[cfg(feature = "bench-metal-direct")]
                DirectKind::Metal => {
                    let mut m = MetalCounts::default();
                    ml_metal_counts(&mut m);
                    SurfaceCounts {
                        imported: m.imported,
                        import_failed: m.import_failed,
                        cap_timeouts: m.cap_timeouts,
                        drawn: m.drawn,
                        no_pass: m.no_pass,
                        owners_created: m.owners_created,
                        owners_destroyed: m.owners_destroyed,
                        peak_live: m.peak_live,
                        ..SurfaceCounts::default()
                    }
                }
            }
        }
    }

    fn drain(kind: DirectKind) -> u64 {
        unsafe {
            match kind {
                DirectKind::Sdl => ml_surface_drain(1000),
                #[cfg(feature = "bench-metal-direct")]
                DirectKind::Metal => ml_metal_drain(1000),
            }
        }
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        unsafe {
            match self.kind {
                DirectKind::Sdl => ml_surface_close(self.ptr),
                #[cfg(feature = "bench-metal-direct")]
                DirectKind::Metal => ml_metal_close(self.ptr),
            }
        }
    }
}

fn direct_details(
    before: SurfaceCounts,
    after: SurfaceCounts,
    session: SurfaceCounts,
    live: u64,
    drain_ms: f64,
    pixel_format: String,
) -> Value {
    json!({
        "imports": after.imported - before.imported,
        "draws": after.drawn - before.drawn,
        "no_pass": after.no_pass - before.no_pass,
        "import_failed": after.import_failed - before.import_failed,
        "cap_timeouts": after.cap_timeouts - before.cap_timeouts,
        "owners_created": after.owners_created - before.owners_created,
        "owners_destroyed": after.owners_destroyed - before.owners_destroyed,
        "peak_live": session.peak_live, "live_after_drain": live, "drain_ms": drain_ms,
        "pixel_format": pixel_format, "filter": "nearest",
        "session": {
            "imported": session.imported, "drawn": session.drawn, "no_pass": session.no_pass,
            "import_failed": session.import_failed, "cap_timeouts": session.cap_timeouts,
            "owners_created": session.owners_created, "owners_destroyed": session.owners_destroyed,
            "textures_created": session.textures_created, "textures_destroyed": session.textures_destroyed,
            "peak_live": session.peak_live,
        }
    })
}

fn capture_pixels(canvas: &Canvas<Window>, dst: Rect, path: &str) -> Result<()> {
    let surface = canvas
        .read_pixels(dst)?
        .convert_format(sdl3::pixels::PixelFormat::RGB24)?;
    let pitch = surface.pitch() as usize;
    let row_bytes = surface.width() as usize * 3;
    let mut out = std::fs::File::create(path)?;
    surface.with_lock(|pixels| {
        for row in pixels.chunks_exact(pitch) {
            out.write_all(&row[..row_bytes])?;
        }
        Ok(())
    })
}

fn paced(o: &Options, clip: &mut Clip, signal: &AtomicBool) -> Result<Measured> {
    let mut decoder = Decoder::open(&DecodePreference::Explicit(o.profile), o.mode, o.policy)?;
    let mut frame = decoder.frame();
    let kind = match o.variant {
        "Z" => Some(DirectKind::Sdl),
        #[cfg(feature = "bench-metal-direct")]
        "M" => Some(DirectKind::Metal),
        _ => None,
    };

    sdl3::hint::set("SDL_VIDEO_MAC_FULLSCREEN_SPACES", "0");
    let sdl = open_sdl()?;
    let video = sdl.video()?;
    let mut window = video.window("Video benchmark", o.mode.width, o.mode.height);
    window.position_centered().high_pixel_density();
    if o.window != WindowMode::Windowed {
        window.fullscreen();
    }
    let mut canvas = create_renderer(window.build()?, Some(c"metal"))
        .map_err(|e| fallback(format!("renderer {e}")))?;
    canvas.window_mut().sync();
    canvas.window_mut().raise();
    canvas.set_draw_color(Color::BLACK);
    let creator = canvas.texture_creator();
    // F and X use the production planar upload, BT.709 limited for both clips.
    let mut tex = if kind.is_none() {
        Some(picture_texture(
            &creator,
            o.mode,
            sdl3::sys::pixels::SDL_COLORSPACE_BT709_LIMITED,
        )?)
    } else {
        None
    };
    let mut direct = kind
        .map(|kind| Direct::open(kind, &canvas, o.mode))
        .transpose()?;
    let mut events = sdl.event_pump()?;
    let layer = unsafe { raw::SDL_GetRenderMetalLayer(canvas.raw()) };
    if layer.is_null() {
        return Err(fallback("SDL returned no Metal layer"));
    }
    unsafe { ml_bench_watch_drawables(layer) };

    let period = 1_000_000_000 / o.mode.fps as u64;
    let nominal = |i: u32| u64::from(i) * 1_000_000_000 / o.mode.fps as u64;
    let mut rows = Vec::with_capacity(o.frames as usize);
    let mut uploads = 0_u64;
    let mut drawn_before = 0;
    let mut last_returned = 0;
    let mut before_returned = 0;
    let mut start = Value::Null;
    let mut before = native();
    let mut direct_before = SurfaceCounts::default();
    let mut flags_start = 0;
    let mut hidden = 0;
    let mut geometry_changes = 0;
    let mut geometry = canvas.output_size()?;
    let mut destination = (0, 0, 0, 0);
    let first = now()[0] + 20_000_000;
    schedule(o)?;
    for i in 0..o.warmup + o.frames {
        let quit = events.poll_iter().any(|e| {
            matches!(
                e,
                Event::Quit { .. }
                    | Event::Window {
                        win_event: WindowEvent::CloseRequested,
                        ..
                    }
            )
        });
        if quit || signal.load(Ordering::Acquire) {
            return Err("benchmark window was closed or interrupted".into());
        }
        if i == o.warmup {
            before_returned = last_returned;
            before = native();
            direct_before = kind.map(Direct::counts).unwrap_or_default();
            flags_start = canvas.window().window_flags().0;
            drawn_before = unsafe { ml_bench_drawable_count() };
            start = snapshot();
        }
        let due = first + nominal(i);
        wait_until(due, o.precise);
        let release = now()[0] as i64 - due as i64;
        clear_times();
        let unit = clip.next();
        let begin = now();
        let meta = decoder.metadata(unit)?;
        decoder.send(unit, meta)?;
        let mut times = [[0; 2]; 4];
        if let Some(direct) = &mut direct {
            direct.receive(&mut decoder, &mut frame, unit.sequence)?;
            times[3] = direct.import_time;
        } else {
            if !matches!(
                decoder.receive(&mut frame, Some(unit))?,
                DecodeOutput::Frame
            ) {
                return Err(fallback(format!(
                    "frame={} missing decode output",
                    unit.sequence
                )));
            }
            if o.variant == "F" || i == 0 {
                let update = now();
                tex.as_mut()
                    .unwrap()
                    .update(None, &frame.0, o.mode.width as usize)?;
                times[0] = delta(update);
                uploads += u64::from(i >= o.warmup);
                if o.variant == "X" {
                    edit(|n| n.stage = NO_DOWNLOAD);
                }
            }
        }
        let output = canvas.output_size()?;
        if output != geometry {
            geometry_changes += u64::from(i >= o.warmup);
            geometry = output;
        }
        let (w, h) = (2560.min(output.0), 1440.min(output.1));
        let (x, y) = ((output.0 - w) as i32 / 2, (output.1 - h) as i32 / 2);
        destination = (x, y, w, h);
        if o.hold_us != 0 {
            wait_until(due + o.hold_us * 1000, true);
        }
        let draw = now();
        // Z clears for itself once it has a drawable, as in the player.
        if o.variant != "Z" {
            canvas.clear();
        }
        let dst = FRect::new(x as f32, y as f32, w as f32, h as f32);
        if let Some(direct) = &direct {
            direct.draw(&canvas, dst)?;
        } else {
            canvas.copy(tex.as_ref().unwrap(), None, dst)?;
        }
        times[1] = delta(draw);
        if i == o.warmup
            && let Some(path) = o.capture_rgb
        {
            capture_pixels(&canvas, Rect::new(x, y, w, h), path)?;
        }
        let present = now();
        if !canvas.present() {
            return Err(fallback(format!("present: {}", sdl3::get_error())));
        }
        times[2] = delta(present);
        last_returned = now()[0];
        if i >= o.warmup {
            let unusable = sdl3::sys::video::SDL_WINDOW_HIDDEN
                | sdl3::sys::video::SDL_WINDOW_MINIMIZED
                | sdl3::sys::video::SDL_WINDOW_OCCLUDED;
            hidden += u64::from(canvas.window().window_flags().0 & unusable.0 != 0);
            rows.push(row(
                release,
                release.max(0) / period as i64,
                begin,
                last_returned as i64 - due as i64,
                unit.data.len(),
                &times,
            ));
        }
        let burn = now()[0] + o.burn_us * 1000;
        while now()[0] < burn {}
    }

    let end = snapshot();
    let after = native();
    let direct_after = kind.map(Direct::counts);
    let mut flags_end = canvas.window().window_flags().0;
    let (mut shown, mut handled, mut missing) = drawables(drawn_before, u64::from(o.frames));
    let until = Instant::now() + Duration::from_millis(500);
    while missing != 0 && Instant::now() < until {
        thread::sleep(Duration::from_millis(10));
        (shown, handled, missing) = drawables(drawn_before, u64::from(o.frames));
    }
    flags_end |= canvas.window().window_flags().0;
    let acquired = unsafe { ml_bench_drawable_count() } - drawn_before;
    let display = canvas.window().get_display()?;
    let mode = display.get_current_display_mode()?;
    let mut extra = json!({
        "renderer": "metal", "video_driver": video.current_video_driver(),
        "sdl_version": sdl3::sys::version::SDL_GetVersion(),
        "output_size": geometry, "destination": destination,
        "display": {"index": display.to_ll().0, "width": mode.w, "height": mode.h, "refresh": mode.refresh_rate},
        "window_flags_start": flags_start, "window_flags_end": flags_end,
        "uploads": uploads, "geometry_changes": geometry_changes, "hidden_frames": hidden,
        "hardware_frames": after.hardware_frames - before.hardware_frames,
        "frame_bytes": frame.0.len(), "period_ns": period, "first_due_ns": first + nominal(o.warmup),
        "drawables": shown, "drawables_handled_total": handled, "drawables_acquired": acquired,
        "drawables_missing_timestamps": missing, "fallbacks": 0,
        "metal_direct": if o.variant == "M" { "required" } else { "off" },
    });
    if let Some(((direct, kind), after)) = direct.zip(kind).zip(direct_after) {
        let pixel_format: String = direct
            .pixel_format
            .to_be_bytes()
            .into_iter()
            .map(char::from)
            .collect();
        drop(direct);
        drop(tex);
        drop(creator);
        drop(canvas);
        let drain_start = Instant::now();
        let live = Direct::drain(kind);
        extra["direct"] = direct_details(
            direct_before,
            after,
            Direct::counts(kind),
            live,
            drain_start.elapsed().as_secs_f64() * 1000.0,
            pixel_format,
        );
    }
    Ok(Measured {
        rows,
        start,
        end,
        elapsed_ns: last_returned - before_returned,
        units: o.frames.into(),
        decoded: o.frames.into(),
        submitted: o.frames.into(),
        leases: decoder.surface_counts(),
        extra,
    })
}

pub(crate) fn run(path: &Path, flags: &[&str], signal: &Arc<AtomicBool>) -> Result<()> {
    let o = match options(flags) {
        Ok(o) => o,
        Err(error) => {
            eprintln!("bench-video: {error}");
            std::process::exit(2);
        }
    };
    let mut clip = Clip::load(path, &o)?;
    edit(|n| {
        n.stage = FULL;
        n.timers = o.timers;
    });
    let m = match paced(&o, &mut clip, signal) {
        Ok(m) => m,
        Err(error) if error.to_string().starts_with("bench-video fallback ") => {
            eprintln!("{error}");
            std::process::exit(4);
        }
        Err(error) => return Err(error),
    };
    let mut columns = COLUMNS.to_vec();
    if matches!(o.variant, "M" | "Z") {
        columns.extend(IMPORT_COLUMNS);
    }
    let rows: Vec<_> = m.rows.iter().map(|row| &row[..columns.len()]).collect();
    let n = native();
    let mut timebase = [0; 2];
    unsafe { mach_timebase_info(&mut timebase) };
    let report = json!({
        "variant": o.variant, "profile": o.profile_name,
        "mode": [o.mode.width, o.mode.height, o.mode.fps],
        "clip": path.display().to_string(), "clip_units": clip.units.len(),
        "warmup_frames": o.warmup, "frames": o.frames, "timers": o.timers,
        "units": m.units, "decoded": m.decoded, "submitted": m.submitted, "elapsed_ns": m.elapsed_ns,
        "leases": {"acquired": m.leases.0, "released": m.leases.1},
        "source": if o.variant == "F" { json!({
            "format": format_name(n.source_format), "strides": n.source_stride,
            "output_format": format_name(n.output_format),
            "export": if n.source_format == n.output_format { "copy" } else { "swscale conversion" },
        }) } else { Value::Null },
        "timebase": timebase, "usage_start": m.start, "usage_end": m.end, "details": m.extra,
        "pacing": {"sched": o.sched, "precise": o.precise, "hold_us": o.hold_us, "burn_us": o.burn_us,
                   "qos": unsafe { ml_bench_qos() }},
        "images": images(), "columns": columns, "rows": rows,
    });
    std::fs::write(o.out, serde_json::to_vec(&report)?)?;
    println!("bench-video wrote {}", o.out);
    Ok(())
}
