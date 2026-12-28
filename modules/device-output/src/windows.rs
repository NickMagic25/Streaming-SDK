//! Convert a single contact into the Win32 synthetic pointer record.
//! The approved monitor and device handles remain with the host.
#![allow(unsafe_code)]
use crate::{Contact, Phase, Request, Tool, abi};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    UI::{
        Controls::{POINTER_TYPE_INFO, POINTER_TYPE_INFO_0},
        Input::Pointer::*,
        WindowsAndMessaging::*,
    },
};

#[repr(C)]
#[derive(Default)]
pub struct Response {
    pub point: POINT,
    pub record: POINTER_TYPE_INFO,
}
#[cfg(feature = "host")]
pub(crate) fn valid(request: &Request, out: &Response) -> bool {
    let [left, top, right, bottom] = request.bounds;
    let inside = |p: POINT| (left..right).contains(&p.x) && (top..bottom).contains(&p.y);
    if request.kind == abi::MOUSE {
        return inside(out.point);
    }
    // SAFETY: The tag and requested tool choose the same Win32 record.
    // Both layouts consist of plain data and are initialized by the converter.
    let info = unsafe {
        match (request.kind, out.record.r#type) {
            (abi::TOUCH, PT_TOUCH) => out.record.Anonymous.touchInfo.pointerInfo,
            (abi::PEN, PT_PEN) => out.record.Anonymous.penInfo.pointerInfo,
            _ => return false,
        }
    };
    info.pointerId == u32::from(request.slot)
        && info.pointerType == out.record.r#type
        && inside(info.ptPixelLocation)
}

pub fn convert(request: &Request) -> Option<Response> {
    let bounds = Bounds(request.bounds);
    let [left, top, right, bottom] = request.bounds;
    if right.checked_sub(left)? <= 0 || bottom.checked_sub(top)? <= 0 {
        return None;
    }
    let mut out = Response::default();
    if request.kind == abi::MOUSE {
        out.point = bounds.point(request.x, request.y);
    } else {
        let (contact, phase) = request.decode()?;
        out.record = bounds.record(usize::from(request.slot), contact, phase);
    }
    Some(out)
}
#[derive(Clone, Copy)]
struct Bounds([i32; 4]);

impl Bounds {
    fn point(self, x: u16, y: u16) -> POINT {
        let [left, top, right, bottom] = self.0;
        let axis = |value: u16, start: i32, end: i32| {
            start + ((i64::from(end - start - 1) * i64::from(value) + 32767) / 65535) as i32
        };
        POINT {
            x: axis(x, left, right),
            y: axis(y, top, bottom),
        }
    }

    fn record(self, index: usize, contact: Contact, phase: Phase) -> POINTER_TYPE_INFO {
        let sample = contact.sample;
        let touch = matches!(contact.tool, Tool::Touch(_));
        let kind = if touch { PT_TOUCH } else { PT_PEN };
        let touching = contact.touching && !phase.ends();
        let mut flags = match phase {
            Phase::Down => POINTER_FLAG_DOWN,
            Phase::Up => POINTER_FLAG_UP,
            Phase::Cancel | Phase::CancelAll => {
                POINTER_FLAG_CANCELED
                    | if contact.touching {
                        POINTER_FLAG_UP
                    } else {
                        POINTER_FLAG_UPDATE
                    }
            }
            _ => POINTER_FLAG_UPDATE,
        };
        if !phase.ends() {
            flags |= POINTER_FLAG_INRANGE;
        }
        if touching {
            flags |= POINTER_FLAG_INCONTACT;
        }
        let point = self.point(sample.x, sample.y);
        let info = POINTER_INFO {
            pointerType: kind,
            pointerId: index as u32,
            pointerFlags: flags,
            ptPixelLocation: point,
            ..Default::default()
        };
        let pressure = (u32::from(sample.pressure) * 1024 + 32767) / 65535;
        let data = match contact.tool {
            Tool::Touch(_) => {
                let mut fields = POINTER_TOUCH_INFO {
                    pointerInfo: info,
                    ..Default::default()
                };
                if touching && pressure != 0 {
                    fields.touchMask |= TOUCH_MASK_PRESSURE;
                    fields.pressure = pressure;
                }
                if let Some(angle) = sample.rotation {
                    fields.touchMask |= TOUCH_MASK_ORIENTATION;
                    fields.orientation = u32::from(angle);
                }
                if touching && sample.major != 0 {
                    let [left, top, right, bottom] = self.0;
                    let angle = f64::from(sample.rotation.unwrap_or(0)).to_radians();
                    let major = f64::from(sample.major);
                    let minor = if sample.minor == 0 {
                        major
                    } else {
                        f64::from(sample.minor)
                    };
                    let radius = |size: i32, sin: f64, cos: f64| {
                        (f64::from(size) * (sin * major).hypot(cos * minor) / 131070.)
                            .round()
                            .max(1.) as i32
                    };
                    let (s, c) = angle.sin_cos();
                    let dx = radius(right - left, s, c);
                    let dy = radius(bottom - top, c, s);
                    fields.touchMask |= TOUCH_MASK_CONTACTAREA;
                    fields.rcContact = RECT {
                        left: point.x.saturating_sub(dx).max(left),
                        top: point.y.saturating_sub(dy).max(top),
                        right: point.x.saturating_add(dx).min(right),
                        bottom: point.y.saturating_add(dy).min(bottom),
                    };
                }
                POINTER_TYPE_INFO_0 { touchInfo: fields }
            }
            Tool::Pen { eraser, buttons } => {
                let mut fields = POINTER_PEN_INFO {
                    pointerInfo: info,
                    ..Default::default()
                };
                if eraser {
                    fields.penFlags |= PEN_FLAG_ERASER;
                }
                if buttons != 0 {
                    fields.penFlags |= PEN_FLAG_BARREL;
                }
                if touching && pressure != 0 {
                    fields.penMask |= PEN_MASK_PRESSURE;
                    fields.pressure = pressure;
                }
                if let Some(angle) = sample.rotation {
                    fields.penMask |= PEN_MASK_ROTATION;
                    fields.rotation = u32::from(angle);
                }
                if let Some([x, y]) = sample.tilt_axes() {
                    fields.penMask |= PEN_MASK_TILT_X | PEN_MASK_TILT_Y;
                    fields.tiltX = x;
                    fields.tiltY = y;
                }
                POINTER_TYPE_INFO_0 { penInfo: fields }
            }
        };
        POINTER_TYPE_INFO {
            r#type: kind,
            Anonymous: data,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Sample;
    #[test]
    fn apollo_windows_contact_records_target_the_pinned_monitor() {
        let display = Bounds([-1920, -1080, 0, 0]);
        let origin = display.point(0, 0);
        assert_eq!((origin.x, origin.y), (-1920, -1080));
        let sample = Sample {
            x: u16::MAX,
            y: u16::MAX,
            pressure: 32768,
            tilt: Some(45),
            rotation: Some(90),
            major: 2000,
            minor: 1000,
        };
        let contact = Contact {
            tool: Tool::Touch(12345),
            sample,
            touching: true,
        };
        let down = display.record(3, contact, Phase::Down);
        assert_eq!(down.r#type, PT_TOUCH);
        // SAFETY: the record tag above selects the active union member.
        let down = unsafe { down.Anonymous.touchInfo };
        assert_eq!(down.pointerInfo.pointerId, 3);
        assert_eq!(down.pointerInfo.ptPixelLocation.x, -1);
        assert_eq!(down.pointerInfo.ptPixelLocation.y, -1);
        assert_eq!(down.pressure, 512);
        assert_eq!(down.rcContact.right, 0);
        assert_eq!(
            down.pointerInfo.pointerFlags,
            POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN
        );
        // SAFETY: same touch record, now cancelled.
        let cancel = unsafe {
            display
                .record(3, contact, Phase::Cancel)
                .Anonymous
                .touchInfo
        };
        assert_eq!(
            cancel.pointerInfo.pointerFlags,
            POINTER_FLAG_UP | POINTER_FLAG_CANCELED
        );
        let pen = display.record(
            0,
            Contact {
                tool: Tool::Pen {
                    eraser: true,
                    buttons: 2,
                },
                ..contact
            },
            Phase::Move,
        );
        assert_eq!(pen.r#type, PT_PEN);
        // SAFETY: the pen record tag above selects the active union member.
        let pen = unsafe { pen.Anonymous.penInfo };
        assert_eq!(pen.penFlags, PEN_FLAG_BARREL | PEN_FLAG_ERASER);
        assert_eq!((pen.tiltX, pen.tiltY, pen.pressure), (-45, 0, 512));
    }
}
