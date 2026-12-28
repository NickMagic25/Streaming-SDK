//! Compile a color transform once. The viewer can apply these bounded tables
//! to chroma planes without sending the worker video or device access.

pub const TABLE_BYTES: usize = 256 + 1024 * 2;

pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    let &[strength @ 0..=100] = input else {
        return None;
    };
    let strength = u32::from(strength);
    let mix = |sample, neutral| ((100 - strength) * sample + strength * neutral + 50) / 100;
    let mut tables = Vec::with_capacity(TABLE_BYTES);
    tables.extend((0..256u32).map(|v| mix(v, 128u32) as u8));
    for sample in 0..1024u32 {
        tables.extend_from_slice(&(mix(sample, 512u32) as u16).to_le_bytes());
    }
    Some(tables)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_and_bounds() {
        assert!(request(&[]).is_none());
        assert!(request(&[101]).is_none());
        assert!(request(&[50, 10]).is_none());
        let tables = request(&[100]).unwrap();
        assert_eq!(tables.len(), TABLE_BYTES);
        assert!(tables[..256].iter().all(|&v| v == 128));
        assert!(
            tables[256..]
                .as_chunks::<2>()
                .0
                .iter()
                .all(|&v| v == [0, 2])
        );
        let tables = request(&[0]).unwrap();
        assert!(tables[..256].iter().copied().eq(0..=255));
        assert!(
            tables[256..]
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .enumerate()
                .all(|(i, bytes)| bytes == (i as u16).to_le_bytes())
        );
    }
}
