//! The host owns one uinput descriptor per authorized device class.
//! Convert an admitted contact into an atomic group of Linux input events.
use crate::{Request, Tool, abi};
const TOUCH: u16 = 0x14a;
const PEN: u16 = 0x140;
const ERASER: u16 = 0x141;
const STYLUS: [u16; 3] = [0x14b, 0x14c, 0x149];
const X: u16 = 0;
const Y: u16 = 1;
const PRESSURE: u16 = 0x18;
const DISTANCE: u16 = 0x19;
const TILT_X: u16 = 0x1a;
const TILT_Y: u16 = 0x1b;
const SLOT: u16 = 0x2f;
const MAJOR: u16 = 0x30;
const MINOR: u16 = 0x31;
const ORIENTATION: u16 = 0x34;
const MT_X: u16 = 0x35;
const MT_Y: u16 = 0x36;
const TRACKING: u16 = 0x39;
const MT_PRESSURE: u16 = 0x3a;
const MT_DISTANCE: u16 = 0x3b;
const MAX: i32 = u16::MAX as i32;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}
#[repr(C)]
#[derive(Default)]
pub struct Response {
    count: u32,
    events: [Event; 16],
}
impl Response {
    pub fn events(&self) -> &[Event] {
        &self.events[..self.count as usize]
    }
    fn push(&mut self, kind: u16, code: u16, value: i32) {
        self.events[self.count as usize] = Event { kind, code, value };
        self.count += 1;
    }
    fn absolute(&mut self, code: u16, value: i32) {
        self.push(3, code, value);
    }
    fn key(&mut self, code: u16, down: bool) {
        self.push(1, code, i32::from(down));
    }
    fn coordinates(&mut self, x: u16, y: u16) {
        self.absolute(X, i32::from(x));
        self.absolute(Y, i32::from(y));
    }
}

/// The provider cannot switch descriptors or create new classes of devices.
#[cfg(feature = "host")]
pub(crate) fn valid(request: &Request, response: &Response) -> bool {
    if response.count == 0 || response.count as usize > response.events.len() {
        return false;
    }
    let mut x = false;
    let mut y = false;
    let mut slot = false;
    let mut tracking = false;
    for &Event { kind, code, value } in response.events() {
        match (kind, code, request.kind) {
            (1, TOUCH, abi::TOUCH | abi::PEN) if (0..=1).contains(&value) => (),
            (1, PEN | ERASER | 0x14b | 0x14c | 0x149, abi::PEN) if (0..=1).contains(&value) => (),
            (3, X, _) if (0..=MAX).contains(&value) => x = true,
            (3, Y, _) if (0..=MAX).contains(&value) => y = true,
            (3, SLOT, abi::TOUCH) if value == i32::from(request.slot) && !slot => slot = true,
            (3, TRACKING, abi::TOUCH) if slot && value == request.tracking && value >= -1 => {
                tracking = true
            }
            (3, MT_X | MT_Y | MT_PRESSURE | MT_DISTANCE | MAJOR | MINOR, abi::TOUCH)
                if slot && (0..=MAX).contains(&value) => {}
            (3, ORIENTATION, abi::TOUCH) if slot && (-90..=90).contains(&value) => (),
            (3, PRESSURE | DISTANCE, abi::PEN) if (0..=MAX).contains(&value) => (),
            (3, TILT_X | TILT_Y, abi::PEN) if (-90..=90).contains(&value) => (),
            _ => return false,
        }
    }
    match request.kind {
        abi::TOUCH => {
            slot && (request.tracking == -2 || tracking) && response.events()[0].code == TOUCH
        }
        abi::PEN | abi::MOUSE => x && y,
        _ => false,
    }
}

pub fn convert(request: &Request) -> Option<Response> {
    let mut plan = Response::default();
    if request.kind == abi::MOUSE {
        plan.coordinates(request.x, request.y);
        return Some(plan);
    }
    let (c, phase) = request.decode()?;
    let sample = c.sample;
    let touching = c.touching && !phase.ends();
    let pressure = if !touching {
        0
    } else if sample.pressure == 0 {
        MAX / 2
    } else {
        i32::from(sample.pressure)
    };
    let distance = if touching || phase.ends() {
        0
    } else {
        i32::from(sample.pressure.max(1))
    };
    match c.tool {
        Tool::Touch(_) => {
            plan.key(TOUCH, request.primary != 0);
            plan.absolute(SLOT, i32::from(request.slot));
            if request.tracking != -2 {
                plan.absolute(TRACKING, request.tracking);
            }
            if !phase.ends() {
                plan.absolute(MT_X, i32::from(sample.x));
                plan.absolute(MT_Y, i32::from(sample.y));
                plan.absolute(MT_PRESSURE, pressure);
                plan.absolute(MT_DISTANCE, distance);
                plan.absolute(MAJOR, i32::from(sample.major));
                plan.absolute(MINOR, i32::from(sample.minor));
                let orientation = (i32::from(sample.rotation.unwrap_or(0)) + 90) % 180 - 90;
                plan.absolute(ORIENTATION, orientation);
            }

            if request.primary != 0 {
                plan.coordinates(request.primary_x, request.primary_y);
            }
        }
        Tool::Pen { eraser, buttons } => {
            plan.key(TOUCH, touching);
            plan.key(PEN, !phase.ends() && !eraser);
            plan.key(ERASER, !phase.ends() && eraser);
            for (index, key) in STYLUS.into_iter().enumerate() {
                plan.key(key, !phase.ends() && buttons & (1 << index) != 0);
            }
            plan.coordinates(sample.x, sample.y);
            plan.absolute(PRESSURE, pressure);
            plan.absolute(DISTANCE, distance);
            let [x, y] = sample.tilt_axes().unwrap_or([0, 0]);
            plan.absolute(TILT_X, x);
            plan.absolute(TILT_Y, y);
        }
    }
    Some(plan)
}
