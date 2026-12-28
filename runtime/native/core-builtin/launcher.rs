//! The launcher needs a finite navigation and window policy. Return the full
//! table once, so settings, device state and library contents stay in Qt.
const PCS: u8 = 0;
const LIBRARY: u8 = 1;
const SETTINGS: u8 = 2;

// Mode IDs follow the launcher's windowed, maximized and fullscreen choices.
fn window_mode(preference: u8, controller_fullscreen: bool, override_mode: i8) -> u8 {
    match override_mode {
        1 => 2,
        0 => u8::from(preference == 1),
        _ if controller_fullscreen => 2,
        _ => preference,
    }
}

pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    if input != b"launcher-ui/1\n" {
        return None;
    }
    let mut layout = b"M7UI1".to_vec();
    layout.extend([PCS, LIBRARY, SETTINGS]);
    layout.extend([LIBRARY, SETTINGS, PCS]); // section cycle with a selected library
    layout.extend([PCS, SETTINGS]); // section cycle before host selection
    layout.extend([0, 1, 2, 3, 4, 5, 6, 7, 8]); // stable settings category IDs
    for override_mode in -1..=1 {
        for controller_fullscreen in [false, true] {
            for preference in 0..=2 {
                layout.push(window_mode(
                    preference,
                    controller_fullscreen,
                    override_mode,
                ));
            }
        }
    }
    Some(layout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_supported_layout_contract() {
        assert!(request(b"launcher-ui/2\n").is_none());
        assert!(request(b"launcher-ui/1\nextra").is_none());
        let table = request(b"launcher-ui/1\n").unwrap();
        assert_eq!(table.len(), 40);
        assert_eq!(&table[11..13], &[PCS, SETTINGS]);
        assert_eq!(&table[22..28], &[0, 1, 2, 2, 2, 2]);
        assert_eq!(&table[28..34], &[0, 1, 0, 0, 1, 0]);
        assert_eq!(&table[34..], &[2; 6]);
    }
}
