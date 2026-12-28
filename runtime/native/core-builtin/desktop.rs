//! Compute the desktop policy once. The worker needs only three preferences,
//! never raw events, a window, device handles, the clipboard or a transport.

// Zero entries denote unmapped SDL scancodes. The SDL button values are 1..=5.
pub const SCANCODES: usize = 256;
pub const BUTTONS: usize = 5;
pub const WHEEL: usize = 255; // all signed deltas from -127 through 127
pub const BYTES: usize = SCANCODES + BUTTONS + WHEEL + 4;

pub const POSITION: u8 = 1;
pub const DELTA: u8 = 2;
pub const PRESS: u8 = 4;
pub const RELEASE: u8 = 8;
// First contact, motion, lift after motion, tap (lift without motion).
pub const DIRECT: [u8; 4] = [POSITION | PRESS, POSITION, RELEASE, RELEASE];
pub const TRACKPAD: [u8; 4] = [0, DELTA, 0, PRESS | RELEASE];

pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    let [1, swap @ 0..=1, reverse @ 0..=1, trackpad @ 0..=1] = *input else {
        return None;
    };
    let mut result = Vec::with_capacity(BYTES);
    result.extend((0..SCANCODES as u32).map(vk));
    result.extend(if swap == 1 {
        [3, 2, 1, 4, 5]
    } else {
        [1, 2, 3, 4, 5]
    });
    result.extend((-127i8..=127).map(|d| if reverse == 1 { -d } else { d } as u8));
    result.extend(if trackpad == 1 { TRACKPAD } else { DIRECT });
    Some(result)
}

fn vk(s: u32) -> u8 {
    match s {
        4..=29 => (65 + s - 4) as u8,
        30..=38 => (49 + s - 30) as u8,
        39 => 48,
        40 | 88 => 13,
        41 => 27,
        42 => 8,
        43 => 9,
        44 => 32,
        45 => 0xbd,
        46 => 0xbb,
        47 => 0xdb,
        48 => 0xdd,
        49 => 0xdc,
        51 => 0xba,
        52 => 0xde,
        53 => 0xc0,
        54 => 0xbc,
        55 => 0xbe,
        56 => 0xbf,
        57 => 20,
        58..=69 => (112 + s - 58) as u8,
        70 => 44,
        71 => 145,
        72 => 19,
        73 => 45,
        74 => 36,
        75 => 33,
        76 => 46,
        77 => 35,
        78 => 34,
        79 => 39,
        80 => 37,
        81 => 40,
        82 => 38,
        83 => 144,
        84 => 111,
        85 => 106,
        86 => 109,
        87 => 107,
        89..=97 => (97 + s - 89) as u8,
        98 => 96,
        99 => 110,
        101 => 93,
        224 => 162,
        225 => 160,
        226 => 164,
        227 => 91,
        228 => 163,
        229 => 161,
        230 => 165,
        231 => 92,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_only_and_versioned() {
        for invalid in [
            &[][..],
            &[0, 0, 0, 0],
            &[1, 0, 0, 0, 1],
            &[1, 0, 2, 0],
            &[1, 0, 0, 5],
        ] {
            assert!(request(invalid).is_none());
        }
    }

    #[test]
    fn desktop_mappings() {
        let plain = request(&[1, 0, 0, 0]).unwrap();
        let alternate = request(&[1, 1, 1, 1]).unwrap();
        assert_eq!(plain.len(), BYTES);
        assert_eq!(alternate.len(), BYTES);
        assert_eq!(&plain[..SCANCODES], &alternate[..SCANCODES]);
        assert_eq!(plain[4], 65);
        assert_eq!(plain[231], 92);
        assert_eq!(plain[232], 0);
        assert_eq!(&plain[SCANCODES..][..BUTTONS], &[1, 2, 3, 4, 5]);
        assert_eq!(&alternate[SCANCODES..][..BUTTONS], &[3, 2, 1, 4, 5]);
        for delta in -127i16..=127 {
            let index = SCANCODES + BUTTONS + (delta + 127) as usize;
            assert_eq!(plain[index] as i8, delta as i8);
            assert_eq!(alternate[index] as i8, -delta as i8);
        }
        assert_eq!(&plain[BYTES - 4..], &DIRECT);
        assert_eq!(&alternate[BYTES - 4..], &TRACKPAD);
    }
}
