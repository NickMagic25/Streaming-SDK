// Private transport for the embedded executable. Only the host allocates
// channel and request IDs. A refused operation invalidates that channel.
pub const OPEN: u8 = 1;
pub const CALL: u8 = 2;
pub const CLOSE: u8 = 3;
// The two roles must already be open on the same video lane. The first
// four payload bytes identify the repair role paired with the planner.
#[cfg(windows)]
pub const PLAN_REPAIR: u8 = 4;
pub const REFUSED: u32 = u32::MAX;
pub const MAX_CALLS: usize = 32;
pub const HEADER: usize = 18;
pub const VIDEO: u8 = 0;
pub const AUDIO: u8 = 1;
pub const CONTROL: u8 = 2;

pub fn lane(owner: &str) -> u8 {
    match owner {
        "core.opus-sdl" | "core.stereo-worker" => AUDIO,
        "core.video-decoder"
        | "core.sdl-render"
        | "core.dxgi-render"
        | "core.grayscale"
        | "core.vrr"
        | "core.video-repair.fsr3" => VIDEO,
        _ => CONTROL,
    }
}
