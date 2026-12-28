//! Linked video decoder policy. The broker owns the codec and GPU objects.
//! No device path, bitstream bytes, decoded pixels or clocks cross the pipe.
pub const PLAN: u8 = 1;
pub const PACKET: u8 = 2;

// Each backend is a distinct bit in the broker's available set.
pub const SOFTWARE: u8 = 1;
pub const VAAPI: u8 = 2;
pub const DEVICE: u8 = 4; // D3D11VA or the negotiated PyroWave device
pub const DIRECT: u8 = 8; // resident Vulkan planes

pub const AUTO: u8 = 0;
pub const SOFTWARE_ONLY: u8 = 1;
pub const HARDWARE_ONLY: u8 = 2;

pub const MAX_PACKETS: usize = 4096;

pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    match input {
        // Prefer a device. Software at the end of a plan also specifies
        // recovery at an IDR if hardware fails after a successful open.
        &[PLAN, available, policy] => {
            let permitted = match policy {
                AUTO => available,
                SOFTWARE_ONLY => available & SOFTWARE,
                HARDWARE_ONLY => available & !SOFTWARE,
                _ => return None,
            };
            let mut order = Vec::new();
            for backend in [DIRECT, DEVICE, VAAPI, SOFTWARE] {
                if permitted & backend != 0 {
                    order.push(backend);
                }
            }
            if order.is_empty() {
                order.push(0); // No backend satisfies this profile and policy.
            }
            Some(order)
        }
        // The map contains only fragment lengths and flags. Frames without
        // a map are complete. Missing critical fragments are never decodable.
        [PACKET, full @ 0..=1, hdr @ 0..=1, rest @ ..] => {
            let (len, rest) = rest.split_first_chunk::<4>()?;
            let (critical, packets) = rest.split_first_chunk::<2>()?;
            let critical = usize::from(u16::from_le_bytes(*critical));
            let (packets, trailing) = packets.as_chunks::<5>();
            if !trailing.is_empty() || packets.len() > MAX_PACKETS || critical > packets.len() {
                return None;
            }
            let mut total = 0u32;
            let mut lost = 0u16;
            for (i, packet) in packets.iter().enumerate() {
                let bytes = u32::from_le_bytes(packet[..4].try_into().ok()?);
                if bytes == 0 {
                    return None;
                }
                total = total.checked_add(bytes)?;
                match packet[4] {
                    0 | 2 => (),
                    1 if i > 0 && i >= critical => lost += 1,
                    _ => return None,
                }
            }
            if !packets.is_empty() && total != u32::from_le_bytes(*len) {
                return None;
            }
            // Tag 2 marks timing as valid and carries the color range.
            let [lo, hi] = lost.to_le_bytes();
            Some(vec![1 | (*full << 1), *hdr, lo, hi])
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_auto_can_offer_a_software_retry_after_hardware() {
        let both = DEVICE | SOFTWARE;
        assert_eq!(request(&[PLAN, both, AUTO]), Some(vec![DEVICE, SOFTWARE]));
        assert_eq!(request(&[PLAN, both, HARDWARE_ONLY]), Some(vec![DEVICE]));
        assert_eq!(
            request(&[PLAN, VAAPI | SOFTWARE, SOFTWARE_ONLY]),
            Some(vec![SOFTWARE])
        );
        assert_eq!(request(&[PLAN, DIRECT, AUTO]), Some(vec![DIRECT]));
        assert_eq!(request(&[PLAN, DEVICE, SOFTWARE_ONLY]), Some(vec![0]));
        assert_eq!(request(&[PLAN, SOFTWARE, HARDWARE_ONLY]), Some(vec![0]));
        assert_eq!(request(&[PLAN, SOFTWARE, 3]), None);
    }

    #[test]
    fn map_validation_and_frame_tags() {
        let mut unit = vec![PACKET, 1, 1, 6, 0, 0, 0, 0, 0];
        assert_eq!(request(&unit), Some(vec![3, 1, 0, 0]));
        unit.extend([4, 0, 0, 0, 2, 2, 0, 0, 0, 1]);
        unit[7] = 1;
        assert_eq!(request(&unit), Some(vec![3, 1, 1, 0]));
        unit[7] = 2;
        assert_eq!(request(&unit), None);
        unit[7] = 1;
        unit[3] = 7;
        assert_eq!(request(&unit), None);
        unit.pop();
        assert_eq!(request(&unit), None);
    }

    #[test]
    fn bounded_map_can_report_more_than_255_losses() {
        let mut unit = vec![PACKET, 0, 0];
        unit.extend((MAX_PACKETS as u32).to_le_bytes());
        unit.extend([1, 0]); // first fragment is critical
        unit.extend([1, 0, 0, 0, 2]);
        for _ in 1..MAX_PACKETS {
            unit.extend([1, 0, 0, 0, 1]);
        }
        let [lo, hi] = ((MAX_PACKETS - 1) as u16).to_le_bytes();
        assert_eq!(request(&unit), Some(vec![1, 0, lo, hi]));
        unit.extend([1, 0, 0, 0, 0]);
        unit[3..7].copy_from_slice(&((MAX_PACKETS + 1) as u32).to_le_bytes());
        assert_eq!(request(&unit), None);
    }
}
