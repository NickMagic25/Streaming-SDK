//! Player-one selection from a four-slot XInput connection bitmap.
pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    let [mask @ 1..=15] = input.strip_prefix(b"xinput/1")? else {
        return None;
    };
    Some(vec![mask.trailing_zeros() as u8])
}

#[cfg(test)]
mod tests {
    #[test]
    fn first_occupied_slot_is_selected_even_with_gaps() {
        let slots: Vec<_> = (1u8..16)
            .map(|mask| {
                let mut request = b"xinput/1".to_vec();
                request.push(mask);
                super::request(&request).unwrap()[0]
            })
            .collect();
        assert_eq!(slots, [0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0]);
        assert!(super::request(b"sdl-gamepad/1").is_none());
        assert!(super::request(b"xinput/1\x00").is_none());
        assert!(super::request(b"xinput/1\x10").is_none());
    }
}
