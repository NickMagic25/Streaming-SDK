//! SDL mapping policy. Build it on hotplug without sending the worker device IDs,
//! button presses, motion, contacts, or live controller handles.
pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    let classes = input.strip_prefix(b"sdl-gamepad/1")?;
    let mut best = None;
    let mut priority = 0;
    for (index, class) in classes.iter().enumerate() {
        // Choose the first device in the best tier. An idle handheld pad
        // should not steal player one from the external controller.
        let rank = match class {
            0 => 1,     // generic or Xbox
            1 | 2 => 2, // PlayStation or Nintendo
            3 => 3,     // DualSense
            _ => return None,
        };
        if rank > priority {
            best = Some(u32::try_from(index).ok()?);
            priority = rank;
        }
    }
    let mut map = best?.to_le_bytes().to_vec();
    // Invert Y on both sticks in LX, LY, RX, RY order.
    map.push(0b1010);
    // GameStream button bit for each SDL position in the broker's order.
    map.extend([
        12, 13, 14, 15, // A, B, X, Y
        5, 4, 6, 7, // back, start, left and right stick
        8, 9, // shoulders
        0, 1, 2, 3,  // d-pad up, down, left, right
        20, // touch surface click
    ]);
    // Minimum SDL trigger value for each rounded output level 1 through 255.
    for level in 1u32..=255 {
        let edge = (32767 * level - 16383).div_ceil(255) as u16;
        map.extend(edge.to_le_bytes());
    }
    Some(map)
}

#[cfg(test)]
mod tests {
    #[test]
    fn mapping_preserves_full_range_and_positional_controls() {
        let map = super::request(b"sdl-gamepad/1\x00\x01\x02\x03\x03").unwrap();
        assert_eq!(map.len(), 20 + 255 * 2);
        assert_eq!(&map[..5], &[3, 0, 0, 0, 0b1010]);
        assert_eq!(
            &super::request(b"sdl-gamepad/1\x00\x02\x01").unwrap()[..4],
            &[1, 0, 0, 0]
        );
        assert_eq!(
            map[5..20].iter().fold(0u32, |bits, bit| bits | 1 << bit),
            0x10f3ff
        );
        let triggers: Vec<_> = map[20..]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        for n in 0u32..=32767 {
            let rounded = (n * 255 + 16383) / 32767;
            assert_eq!(
                triggers.partition_point(|&x| u32::from(x) <= n),
                rounded as usize
            );
        }
        assert!(super::request(b"xinput/1").is_none());
        assert!(super::request(b"sdl-gamepad/1").is_none());
        assert!(super::request(b"sdl-gamepad/1\x04").is_none());
    }
}
