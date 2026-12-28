//! SDL is already shipped with the viewer. Use its mapped buttons (south, east,
//! west and north are positional) and let the existing GameStream sink present player one.
use super::{Contact, Family, Pad, Sample, Touchpad};
use sdl3::sys::{gamepad::*, hints::*, init::*, joystick::*, power::*, sensor::*};
use std::ptr::NonNull;
use streaming_input::sdl::{MoonlightGamepad, SdlGamepad, SdlModel};

#[cfg(sdl_controllers)]
unsafe extern "C" {
    fn ml_pad_feedback_select(
        handle: *mut SDL_Gamepad,
        is_dualsense: i32,
        capabilities: *mut u16,
        owner: *mut u64,
    );
    fn ml_pad_feedback_remove(handle: *mut SDL_Gamepad);
    fn ml_pad_feedback_reset();
    fn ml_pad_motion_rate(kind: u8) -> u16;
}

struct Controller {
    id: SDL_JoystickID,
    handle: NonNull<SDL_Gamepad>,
    model: SdlModel,
    #[cfg(sdl_controllers)]
    supported_buttons: u32,
    #[cfg(sdl_controllers)]
    sensors: [Sensor; 2],
}

#[cfg(sdl_controllers)]
#[derive(Default)]
struct Sensor {
    rate: u16,
    next: Option<std::time::Instant>,
    value: Option<[f32; 3]>,
}

#[cfg(sdl_controllers)]
impl Sensor {
    fn read(&mut self, handle: *mut SDL_Gamepad, i: usize) -> Option<[f32; 3]> {
        use std::time::{Duration, Instant};
        let kind = [SDL_SENSOR_ACCEL, SDL_SENSOR_GYRO][i];
        let rate = unsafe { ml_pad_motion_rate(i as u8 + 1) };
        if rate != self.rate {
            self.rate = rate;
            self.next = None;
            self.value = None;
        }
        if !unsafe { SDL_GamepadHasSensor(handle, kind) } {
            return None;
        }
        let enabled = unsafe { SDL_GamepadSensorEnabled(handle, kind) };
        if (rate != 0) != enabled {
            self.next = None;
            self.value = None;
            if !unsafe { SDL_SetGamepadSensorEnabled(handle, kind, rate != 0) } {
                return None;
            }
        }
        if rate == 0 {
            return None;
        }
        let now = Instant::now();
        if self.next.is_none_or(|time| now >= time) {
            // Match M6's millisecond decimation and axis units.
            self.next = Some(now + Duration::from_millis(1000u64.div_ceil(rate.into())));
            let mut value = [0.0f32; 3];
            if unsafe { SDL_GetGamepadSensorData(handle, kind, value.as_mut_ptr(), 3) } {
                self.value = Some(if i == 1 {
                    value.map(f32::to_degrees)
                } else {
                    value
                });
            }
        }
        self.value
    }
}

#[cfg(sdl_controllers)]
fn battery(state: SDL_PowerState, percent: i32) -> (u8, u8) {
    // M6's coarse levels: many pads report no exact percentage.
    match (state, percent) {
        (SDL_POWERSTATE_NO_BATTERY | SDL_POWERSTATE_CHARGING | SDL_POWERSTATE_CHARGED, _) => {
            (3, 255)
        }
        (SDL_POWERSTATE_ON_BATTERY, 0..=5) => (2, 5),
        (SDL_POWERSTATE_ON_BATTERY, 6..=20) => (2, 20),
        (SDL_POWERSTATE_ON_BATTERY, 21..=70) => (2, 50),
        (SDL_POWERSTATE_ON_BATTERY, 71..) => (2, 90),
        _ => (0, 255),
    }
}

const DUALSENSE: &str = "SDL DualSense";

fn identity(model: SdlModel) -> (Family, &'static str) {
    use SdlModel::*;
    match model {
        Xbox360 | XboxOne | XboxSeries => (Family::Xbox, "SDL Xbox"),
        DualShock3 => (Family::PlayStation, "SDL DualShock 3"),
        DualShock4 => (Family::PlayStation, "SDL DualShock 4"),
        DualSense => (Family::PlayStation, DUALSENSE),
        SwitchPro => (Family::Nintendo, "SDL Switch Pro"),
        JoyCon => (Family::Nintendo, "SDL Joy-Con"),
        Steam => (Family::Steam, "SDL Steam Controller"),
        Unknown => (Family::Unknown, "SDL mapped gamepad"),
    }
}

// Use the same selection for capability discovery and polling. Guide is local
// to the viewer. Applications using SdlGamepad directly can still forward it.
fn mapped_buttons(mut include: impl FnMut(SDL_GamepadButton) -> bool) -> u32 {
    let mut bits = 0;
    for button in [
        SDL_GAMEPAD_BUTTON_DPAD_UP,
        SDL_GAMEPAD_BUTTON_DPAD_DOWN,
        SDL_GAMEPAD_BUTTON_DPAD_LEFT,
        SDL_GAMEPAD_BUTTON_DPAD_RIGHT,
        SDL_GAMEPAD_BUTTON_START,
        SDL_GAMEPAD_BUTTON_BACK,
        SDL_GAMEPAD_BUTTON_LEFT_STICK,
        SDL_GAMEPAD_BUTTON_RIGHT_STICK,
        SDL_GAMEPAD_BUTTON_LEFT_SHOULDER,
        SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER,
        SDL_GAMEPAD_BUTTON_SOUTH,
        SDL_GAMEPAD_BUTTON_EAST,
        SDL_GAMEPAD_BUTTON_WEST,
        SDL_GAMEPAD_BUTTON_NORTH,
        SDL_GAMEPAD_BUTTON_TOUCHPAD,
        SDL_GAMEPAD_BUTTON_MISC1,
        SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1,
        SDL_GAMEPAD_BUTTON_LEFT_PADDLE1,
        SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2,
        SDL_GAMEPAD_BUTTON_LEFT_PADDLE2,
    ] {
        if include(button) {
            bits |= 1 << button.0;
        }
    }
    bits
}

impl Controller {
    fn read(&self) -> Pad {
        let handle = self.handle.as_ptr();
        let mut sample = SdlGamepad::default();
        // SAFETY: the handle remains open and SDL's joystick lock keeps the sample coherent.
        sample.buttons = mapped_buttons(|button| unsafe { SDL_GetGamepadButton(handle, button) });
        let axis = |a| unsafe { SDL_GetGamepadAxis(handle, a) };
        sample.axes = [
            axis(SDL_GAMEPAD_AXIS_LEFTX),
            axis(SDL_GAMEPAD_AXIS_LEFTY),
            axis(SDL_GAMEPAD_AXIS_RIGHTX),
            axis(SDL_GAMEPAD_AXIS_RIGHTY),
            axis(SDL_GAMEPAD_AXIS_LEFT_TRIGGER),
            axis(SDL_GAMEPAD_AXIS_RIGHT_TRIGGER),
        ];
        let MoonlightGamepad {
            buttons,
            triggers: [lt, rt],
            sticks: [lx, ly, rx, ry],
        } = sample.moonlight();
        Pad {
            buttons,
            lt,
            rt,
            lx,
            ly,
            rx,
            ry,
        }
    }
    fn touchpad(&self, index: i32) -> Option<Touchpad> {
        let handle = self.handle.as_ptr();
        if unsafe { SDL_GetNumGamepadTouchpads(handle) } <= index {
            return None;
        }
        let count = unsafe { SDL_GetNumGamepadTouchpadFingers(handle, index) };
        if count <= 0 {
            return None;
        }
        let fingers = std::array::from_fn(|i| {
            if i as i32 >= count {
                return None;
            }
            let mut down = false;
            let mut contact = Contact {
                x: 0.0,
                y: 0.0,
                pressure: 0.0,
            };
            let read = unsafe {
                SDL_GetGamepadTouchpadFinger(
                    handle,
                    index,
                    i as i32,
                    &mut down,
                    &mut contact.x,
                    &mut contact.y,
                    &mut contact.pressure,
                )
            };
            (read && down).then_some(contact)
        });
        Some(Touchpad {
            device: self.id.0 as i32,
            fingers,
        })
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        // SAFETY: close exactly the reference obtained in SDL_OpenGamepad.
        unsafe {
            #[cfg(sdl_controllers)]
            ml_pad_feedback_remove(self.handle.as_ptr());
            SDL_CloseGamepad(self.handle.as_ptr());
        }
    }
}

struct JoystickLock;
impl JoystickLock {
    fn acquire() -> Self {
        unsafe { SDL_LockJoysticks() };
        Self
    }
}
impl Drop for JoystickLock {
    fn drop(&mut self) {
        unsafe { SDL_UnlockJoysticks() };
    }
}

/// Instance IDs of the attached devices with a gamepad mapping.
fn gamepads() -> Vec<SDL_JoystickID> {
    let mut count = 0;
    // SAFETY: SDL returns an array of count IDs, or NULL, for us to free.
    unsafe {
        let ids = SDL_GetGamepads(&mut count);
        if ids.is_null() {
            return Vec::new();
        }
        let list = std::slice::from_raw_parts(ids, count as usize).to_vec();
        sdl3::sys::stdinc::SDL_free(ids.cast());
        list
    }
}

pub struct Pads {
    controllers: Vec<Controller>,
    #[cfg(sdl_controllers)]
    selected: Option<SDL_JoystickID>,
}
impl Pads {
    pub fn open() -> Result<Self, String> {
        // SDL's Android joystick driver calls Java during initialization.
        // SDL_SetMainReady alone does not provide a JVM in a native process.
        #[cfg(target_os = "android")]
        if !crate::android::has_jvm() {
            return Err("Android gamepad capture requires SDL initialized by a JVM".into());
        }
        // The viewer opens, polls and drops these handles on its SDL event
        // thread; the transport worker receives only plain sampled state.
        // Still read physical state in the background for the local chord.
        unsafe {
            SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, c"1".as_ptr());
            // DualSense over Bluetooth needs enhanced reports for touch.
            // Set the hint before opening pads.
            SDL_SetHint(SDL_HINT_JOYSTICK_ENHANCED_REPORTS, c"1".as_ptr());
            // Respect application hints and environment overrides. Mobile
            // apps decide when to request Bluetooth access themselves.
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            SDL_SetHintWithPriority(
                SDL_HINT_JOYSTICK_HIDAPI_STEAM,
                c"1".as_ptr(),
                SDL_HINT_DEFAULT,
            );
            if !SDL_InitSubSystem(SDL_INIT_GAMEPAD) {
                return Err(sdl3::get_error().to_string());
            }
            // Don't disable the entire joystick/gamepad event groups: those
            // flags also cover device add/remove events.
            // The viewer drains events; polling below still reads the state.
        }
        Ok(Self {
            controllers: Vec::new(),
            #[cfg(sdl_controllers)]
            selected: None,
        })
    }

    pub fn read(&mut self) -> (Sample, Option<&'static str>) {
        self.read_matching(|_| true)
    }

    fn read_matching(
        &mut self,
        matches: impl Fn(SDL_JoystickID) -> bool,
    ) -> (Sample, Option<&'static str>) {
        // SAFETY: the subsystem is live; update cached state and discover
        // hotplug explicitly. Lock the device list across enumeration and open.
        unsafe { SDL_UpdateGamepads() };
        let lock = JoystickLock::acquire();
        // Retiring feedback can join the PCM worker, which may be using SDL.
        let retired: Vec<_> = self
            .controllers
            .extract_if(.., |pad| unsafe {
                !SDL_GamepadConnected(pad.handle.as_ptr())
            })
            .collect();
        for id in gamepads() {
            if !matches(id) || self.controllers.iter().any(|pad| pad.id == id) {
                continue;
            }
            if let Some(handle) = NonNull::new(unsafe { SDL_OpenGamepad(id) }) {
                let model = unsafe {
                    SdlModel::from_sdl3(
                        SDL_GetGamepadType(handle.as_ptr()).0,
                        SDL_GetGamepadVendor(handle.as_ptr()),
                        SDL_GetGamepadProduct(handle.as_ptr()),
                    )
                };
                // Keep the standard buttons available for desktop mappings.
                // Query optional controls once, while opening the device.
                #[cfg(sdl_controllers)]
                let supported_buttons = SdlGamepad {
                    buttons: mapped_buttons(|button| unsafe {
                        SDL_GamepadHasButton(handle.as_ptr(), button)
                    }),
                    ..Default::default()
                }
                .moonlight()
                .buttons
                    | super::STANDARD_BUTTONS;
                self.controllers.push(Controller {
                    id,
                    handle,
                    model,
                    #[cfg(sdl_controllers)]
                    supported_buttons,
                    #[cfg(sdl_controllers)]
                    sensors: Default::default(),
                });
            }
        }
        let mut sample = Sample::default();
        // Prefer identifiable PlayStation/Nintendo/Steam pads over an idle
        // built-in Xbox-style pad. Keep the first pad within each tier.
        let mut selected = None;
        #[cfg(sdl_controllers)]
        {
            self.selected = None;
        }
        let mut priority = 0;
        for pad in &self.controllers {
            let (family, label) = identity(pad.model);
            let rank = match family {
                Family::PlayStation if pad.model == SdlModel::DualSense => 3,
                Family::PlayStation | Family::Nintendo | Family::Steam => 2,
                _ => 1,
            };
            let prefer = rank > priority;
            sample.add(pad.read(), family, prefer);
            if selected.is_none() || prefer {
                sample.touchpad = match family {
                    Family::PlayStation | Family::Steam => pad.touchpad(0),
                    _ => None,
                };
                sample.second = if family == Family::Steam && sample.touchpad.is_some() {
                    pad.touchpad(1)
                } else {
                    None
                };
                selected = Some(label);
                #[cfg(sdl_controllers)]
                {
                    self.selected = Some(pad.id);
                }
                priority = rank;
            }
        }
        drop(lock);
        drop(retired);
        (sample, selected)
    }

    #[cfg(sdl_controllers)]
    pub fn feedback(&mut self) -> super::Feedback {
        let selected = self
            .controllers
            .iter_mut()
            .find(|pad| Some(pad.id) == self.selected);
        let (handle, dualsense) = selected
            .as_ref()
            .map_or((std::ptr::null_mut(), false), |pad| {
                (pad.handle.as_ptr(), pad.model == SdlModel::DualSense)
            });
        let mut result = super::Feedback::default();
        // The viewer alone owns the handle. Never open endpoints while holding
        // the joystick lock (the PCM backend may call back into SDL).
        unsafe {
            ml_pad_feedback_select(
                handle,
                dualsense.into(),
                &mut result.caps,
                &mut result.speaker_owner,
            );
        }
        if let Some(pad) = selected {
            result.buttons = pad.supported_buttons;
            result.motion = std::array::from_fn(|i| pad.sensors[i].read(handle, i));
            let mut percent = -1;
            let state = unsafe { SDL_GetGamepadPowerInfo(handle, &mut percent) };
            result.battery = Some(battery(state, percent));
        }
        result
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        #[cfg(sdl_controllers)]
        unsafe {
            ml_pad_feedback_reset()
        };
        self.controllers.clear();
        unsafe { SDL_QuitSubSystem(SDL_INIT_GAMEPAD) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct VirtualPad {
        id: SDL_JoystickID,
        handle: *mut SDL_Joystick,
    }

    impl VirtualPad {
        fn attach(dualsense: bool) -> Self {
            let mut desc = SDL_VirtualJoystickDesc::new();
            desc.r#type = SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16;
            desc.naxes = SDL_GAMEPAD_AXIS_COUNT.0 as u16;
            desc.nbuttons = SDL_GAMEPAD_BUTTON_COUNT.0 as u16;
            desc.name = if dualsense {
                c"Fixture DualSense"
            } else {
                c"Fixture handheld"
            }
            .as_ptr();
            if dualsense {
                desc.vendor_id = 0x054c;
                desc.product_id = 0x0ce6;
            }
            let _lock = JoystickLock::acquire();
            let id = unsafe { SDL_AttachVirtualJoystick(&desc) };
            assert!(id.0 != 0);
            let handle = unsafe { SDL_OpenJoystick(id) };
            assert!(!handle.is_null());
            Self { id, handle }
        }

        fn press(&self, button: SDL_GamepadButton) {
            assert!(unsafe { SDL_SetJoystickVirtualButton(self.handle, button.0, true) });
        }

        fn axis(&self, axis: SDL_GamepadAxis, value: i16) {
            assert!(unsafe { SDL_SetJoystickVirtualAxis(self.handle, axis.0, value) });
        }
    }

    impl Drop for VirtualPad {
        fn drop(&mut self) {
            let _lock = JoystickLock::acquire();
            unsafe {
                SDL_CloseJoystick(self.handle);
                SDL_DetachVirtualJoystick(self.id);
            }
        }
    }

    #[cfg(sdl_controllers)]
    #[test]
    fn battery_states_match_m6() {
        assert_eq!(battery(SDL_POWERSTATE_UNKNOWN, -1), (0, 255));
        assert_eq!(battery(SDL_POWERSTATE_ERROR, -1), (0, 255));
        assert_eq!(battery(SDL_POWERSTATE_ON_BATTERY, -1), (0, 255));
        for wired in [
            SDL_POWERSTATE_NO_BATTERY,
            SDL_POWERSTATE_CHARGING,
            SDL_POWERSTATE_CHARGED,
        ] {
            assert_eq!(battery(wired, 40), (3, 255));
        }
        for (percent, level) in [
            (0, 5),
            (5, 5),
            (6, 20),
            (20, 20),
            (21, 50),
            (70, 50),
            (71, 90),
            (100, 90),
        ] {
            assert_eq!(battery(SDL_POWERSTATE_ON_BATTERY, percent), (2, level));
        }
    }

    #[test]
    fn identifies_supported_families_and_does_not_guess_unknown_pads() {
        let cases = [
            (SDL_GAMEPAD_TYPE_XBOX360, Family::Xbox, "SDL Xbox"),
            (SDL_GAMEPAD_TYPE_XBOXONE, Family::Xbox, "SDL Xbox"),
            (SDL_GAMEPAD_TYPE_PS3, Family::PlayStation, "SDL DualShock 3"),
            (SDL_GAMEPAD_TYPE_PS4, Family::PlayStation, "SDL DualShock 4"),
            (SDL_GAMEPAD_TYPE_PS5, Family::PlayStation, DUALSENSE),
            (
                SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO,
                Family::Nintendo,
                "SDL Switch Pro",
            ),
            (
                SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT,
                Family::Nintendo,
                "SDL Joy-Con",
            ),
            (
                SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT,
                Family::Nintendo,
                "SDL Joy-Con",
            ),
            (
                SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR,
                Family::Nintendo,
                "SDL Joy-Con",
            ),
            (
                SDL_GAMEPAD_TYPE_UNKNOWN,
                Family::Unknown,
                "SDL mapped gamepad",
            ),
        ];
        for (kind, family, label) in cases {
            assert_eq!(identity(SdlModel::from_sdl3(kind.0, 0, 0)), (family, label));
        }
        assert_eq!(
            identity(SdlModel::from_sdl3(0, 0x054c, 0x0ce6)),
            (Family::PlayStation, DUALSENSE)
        );
        assert_eq!(
            identity(SdlModel::from_sdl3(0, 0x28de, 0x1302)),
            (Family::Steam, "SDL Steam Controller")
        );
    }

    #[test]
    fn viewer_maps_extended_controls_and_reserves_guide() {
        for (button, expected) in [
            (SDL_GAMEPAD_BUTTON_GUIDE, 0),
            (SDL_GAMEPAD_BUTTON_MISC1, 0x20_0000),
            (SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1, 0x01_0000),
            (SDL_GAMEPAD_BUTTON_LEFT_PADDLE1, 0x02_0000),
            (SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2, 0x04_0000),
            (SDL_GAMEPAD_BUTTON_LEFT_PADDLE2, 0x08_0000),
            (SDL_GAMEPAD_BUTTON_TOUCHPAD, 0x10_0000),
        ] {
            let sample = SdlGamepad {
                buttons: mapped_buttons(|b| b == button),
                ..Default::default()
            };
            assert_eq!(sample.moonlight().buttons, expected);
        }
    }

    #[cfg(target_os = "android")]
    #[test]
    fn android_controller_capture_respects_jvm_availability() {
        use crate::input::{Capture, Source};
        if crate::android::has_jvm() {
            return maps_dualsense_and_switches_player_one_on_hotplug();
        }
        assert!(matches!(Pads::open(), Err(reason) if reason.contains("JVM")));
        // Desktop mappings can still supply virtual buttons without a local pad.
        let (mut capture, mut feed, _, launch) =
            Capture::open(Default::default(), true, None, None, None).unwrap();
        assert_eq!(launch.connected, 0);
        capture.refresh(true, 0x1000).unwrap();
        assert_eq!(feed.sample().primary.unwrap().buttons, 0x1000);
        capture.refresh(true, 0).unwrap();
        assert!(feed.sample().primary.is_none());
    }

    #[cfg_attr(not(target_os = "android"), test)]
    fn maps_dualsense_and_switches_player_one_on_hotplug() {
        let mut capture = Pads::open().unwrap();
        let handheld = VirtualPad::attach(false);
        handheld.press(SDL_GAMEPAD_BUTTON_EAST);
        let (sample, label) = capture.read_matching(|id| id == handheld.id);
        assert_eq!(label, Some("SDL mapped gamepad"));
        assert_eq!(sample.primary.unwrap().buttons, 0x2000);

        let dualsense = VirtualPad::attach(true);
        let dualsense_id = dualsense.id;
        let handheld_id = handheld.id;
        let matches = |id| id == handheld_id || id == dualsense_id;
        assert_eq!(capture.read_matching(matches).1, Some("SDL DualSense"));
        dualsense.press(SDL_GAMEPAD_BUTTON_SOUTH);
        dualsense.press(SDL_GAMEPAD_BUTTON_DPAD_UP);
        dualsense.axis(SDL_GAMEPAD_AXIS_LEFTX, -12000);
        dualsense.axis(SDL_GAMEPAD_AXIS_LEFTY, i16::MIN);
        dualsense.axis(SDL_GAMEPAD_AXIS_RIGHTX, 23000);
        dualsense.axis(SDL_GAMEPAD_AXIS_RIGHTY, 30000);
        dualsense.axis(SDL_GAMEPAD_AXIS_LEFT_TRIGGER, 0); // halfway on virtual raw axis
        dualsense.axis(SDL_GAMEPAD_AXIS_RIGHT_TRIGGER, i16::MAX);
        let (sample, label) = capture.read_matching(matches);
        assert_eq!(label, Some("SDL DualSense"));
        assert_eq!(
            sample.primary,
            Some(Pad {
                buttons: 0x1001,
                lt: 127,
                rt: 255,
                lx: -12000,
                ly: 32767,
                rx: 23000,
                ry: -30000,
            })
        );
        assert_eq!(sample.family, Family::PlayStation);
        assert!(!sample.disconnect);

        for button in [
            SDL_GAMEPAD_BUTTON_START,
            SDL_GAMEPAD_BUTTON_BACK,
            SDL_GAMEPAD_BUTTON_LEFT_SHOULDER,
            SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER,
        ] {
            handheld.press(button);
        }
        assert!(capture.read_matching(matches).0.disconnect); // non-primary pad
        drop(dualsense);
        let (sample, label) = capture.read_matching(matches);
        assert_eq!(label, Some("SDL mapped gamepad"));
        assert_eq!(sample.primary.unwrap().buttons, 0x2330);
        assert_eq!(sample.family, Family::Unknown);
        drop(handheld);
        // No attached handles remain, even after SDL updates its device list.
        assert!(capture.read_matching(matches).0.primary.is_none());

        let reconnected = VirtualPad::attach(true);
        assert_ne!(reconnected.id, dualsense_id);
        reconnected.press(SDL_GAMEPAD_BUTTON_NORTH);
        let (sample, label) = capture.read_matching(|id| id == reconnected.id);
        assert_eq!(label, Some("SDL DualSense"));
        assert_eq!(sample.primary.unwrap().buttons, 0x8000);
    }
}
