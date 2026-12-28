//! Each channel binds once to a host-selected role. The trusted built-in
//! image has no file, device, network or other SDK channels.
#[path = "audio.rs"]
pub(crate) mod audio;
#[path = "decoder.rs"]
pub(crate) mod decoder;
#[path = "desktop.rs"]
pub(crate) mod desktop;
#[path = "gamepad.rs"]
pub(crate) mod gamepad;
#[path = "grayscale.rs"]
pub(crate) mod grayscale;
#[path = "host.rs"]
pub(crate) mod host;
#[path = "launcher.rs"]
pub(crate) mod launcher;
#[cfg(feature = "multiseat")]
#[path = "multiseat.rs"]
pub(crate) mod multiseat;
#[path = "renderer.rs"]
pub(crate) mod renderer;
#[path = "session.rs"]
pub(crate) mod session;
#[path = "transport.rs"]
pub(crate) mod transport;
#[cfg(windows)]
#[path = "xinput.rs"]
pub(crate) mod xinput;

pub(crate) type Handler = fn(&[u8]) -> Option<Vec<u8>>;
pub(crate) const LIMIT: usize = 4 * 1024 * 1024;
pub(crate) const MAGIC: &[u8; 8] = b"M7CORE03";

pub(crate) fn handler(owner: &str) -> Option<Handler> {
    Some(match owner {
        "core.launcher-ui" => launcher::request,
        "core.video-decoder" => decoder::request,
        "core.grayscale" => grayscale::request,
        "core.sdl-render" => renderer::sdl,
        "core.dxgi-render" => renderer::dxgi,
        #[cfg(feature = "multiseat")]
        "core.multiseat" => multiseat::request,
        "core.sdl-desktop" => desktop::request,
        "core.opus-sdl" | "core.stereo-worker" => audio::request,
        "core.common-c" => transport::request,
        "core.host-provider.gamestream" => host::request,
        "core.session-provider.gamestream" => session::request,
        "core.sdl-gamepad" => gamepad::request,
        #[cfg(windows)]
        "core.xinput" => xinput::request,
        _ => return None,
    })
}
