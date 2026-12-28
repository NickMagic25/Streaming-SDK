//! Presentation policy. Requests describe capabilities and the selected
//! effects, never pictures, platform handles or device identities.
pub const SDL: u8 = 1;
pub const VULKAN_IMAGES: u8 = 2;
pub const VULKAN_SLOTS: u8 = 3;
pub const DXGI_WINDOW: u8 = 4;
pub const DXGI_MODE: u8 = 5;
pub const FRAME: u8 = 6;
// Keep this single-byte command outside the grayscale strength range.
pub const GRAPH: u8 = 0x80;
const GRAPH_HEIGHT: usize = 64;
pub const GRAPH_BYTES: usize = GRAPH_HEIGHT * 4;

// Each graph row has a minimum elapsed time. The worker defines the
// scale once. The renderer can then map a submit interval without IPC.
pub struct GraphScale([u32; GRAPH_HEIGHT]);

impl GraphScale {
    pub fn parse(bytes: [u8; GRAPH_BYTES]) -> Option<Self> {
        let (rows, _) = bytes.as_chunks::<4>();
        let scale = Self(std::array::from_fn(|i| u32::from_le_bytes(rows[i])));
        (scale.0[0] > 0 && scale.0.windows(2).all(|p| p[0] < p[1])).then_some(scale)
    }

    pub fn height(&self, elapsed_us: u32) -> u8 {
        self.0.partition_point(|&min| min <= elapsed_us) as u8
    }
}

pub const REPAIR: u8 = 1;
pub const GATE: u8 = 2;
pub const OVERLAY: u8 = 4;
pub const STATS: u8 = 8;

pub fn sdl(input: &[u8]) -> Option<Vec<u8>> {
    match *input.first()? {
        SDL | VULKAN_IMAGES | VULKAN_SLOTS | FRAME | GRAPH => request(input),
        _ => None,
    }
}

pub fn dxgi(input: &[u8]) -> Option<Vec<u8>> {
    match input {
        [DXGI_MODE | DXGI_WINDOW, ..] | [FRAME, _, _, _, 0, 0, _, _] => request(input),
        _ => None,
    }
}

fn request(input: &[u8]) -> Option<Vec<u8>> {
    let (&op, args) = input.split_first()?;
    if op != DXGI_MODE && args.iter().any(|&v| v > 1) {
        return None;
    }
    Some(match (op, args) {
        (SDL, &[repair, wayland, pacing]) => vec![repair | (wayland & pacing)],
        // A timed FIFO can use five images. Other paced paths need three.
        (VULKAN_IMAGES, &[wayland, ullm, vrr, slots, fifo]) => {
            vec![if wayland & ullm & vrr == 0 {
                0
            } else if slots & fifo != 0 {
                5
            } else {
                3
            }]
        }
        (VULKAN_SLOTS, &[adaptive, ullm, repair, deadline_swap, slots]) => {
            let replacement = adaptive & ullm & repair & deadline_swap;
            let core = adaptive & ullm & slots & (replacement | (1 - repair));
            vec![replacement, core]
        }
        (DXGI_WINDOW, &[control, pace, vrr, scheduled, vsync]) => {
            vec![control | (pace & (vrr | (scheduled & vsync)))]
        }
        (DXGI_MODE, bytes) => dxgi_mode(bytes)?,
        (FRAME, &[generated, verify, repair, feedback, automatic, graph, stats]) => {
            // Generated pictures carry no source time. A stats-only feedback
            // tracker cannot gate the display, and upload checks use raw pixels.
            let repair = repair & (1 - generated) & (1 - verify);
            let gate = feedback & (1 - automatic);
            vec![(repair * REPAIR) | (gate * GATE) | (graph * OVERLAY) | (stats * STATS)]
        }
        (GRAPH, []) => (1..=GRAPH_HEIGHT as u32)
            .flat_map(|row| (row * 1000).to_le_bytes())
            .collect(),
        _ => return None,
    })
}

// Same M7PresentMode values as the DXGI broker. Return the initial mode
// and the mode to use only if opening Composition actually fails.
fn dxgi_mode(bytes: &[u8]) -> Option<Vec<u8>> {
    let &[
        vrr,
        ullm,
        vsync,
        tearing,
        matched,
        guarded,
        composition,
        ref rates @ ..,
    ] = bytes
    else {
        return None;
    };
    if rates.len() != 8
        || !matches!(ullm, 0 | 1 | 3)
        || [vrr, vsync, tearing, matched, guarded, composition]
            .iter()
            .any(|&v| v > 1)
    {
        return None;
    }
    let fps = i32::from_le_bytes(rates[..4].try_into().ok()?);
    let hz = i32::from_le_bytes(rates[4..].try_into().ok()?);
    let choose = |composition: bool| {
        if matched == 0 || fps <= 0 || fps > hz {
            return 0;
        }
        if vsync == 0 {
            return if vrr & tearing != 0 { 2 } else { 0 };
        }
        if vrr & tearing != 0 {
            if composition && fps < hz {
                return 3;
            }
            if guarded != 0 {
                return 1;
            }
        }
        if ullm != 0 && composition { 4 } else { 0 }
    };
    let limited =
        ullm == 1 && vrr & vsync & tearing & matched & composition != 0 && hz > 1 && fps >= hz;
    Some(vec![
        choose(composition != 0),
        choose(false),
        limited.into(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vulkan_replacements_require_a_matching_repair_provider() {
        assert_eq!(sdl(&[VULKAN_IMAGES, 1, 1, 1, 1, 1]).unwrap(), [5]);
        assert_eq!(sdl(&[VULKAN_IMAGES, 0, 1, 1, 1, 1]).unwrap(), [0]);
        assert_eq!(sdl(&[VULKAN_SLOTS, 1, 1, 1, 1, 1]).unwrap(), [1, 1]);
        assert_eq!(sdl(&[VULKAN_SLOTS, 1, 1, 1, 0, 1]).unwrap(), [0, 0]);
        assert_eq!(sdl(&[VULKAN_SLOTS, 1, 1, 0, 0, 1]).unwrap(), [0, 1]);
    }

    #[test]
    fn dxgi_refresh_boundary_and_composition_fallback() {
        let modes = |fps: i32| {
            let mut bytes = vec![DXGI_MODE, 1, 1, 1, 1, 1, 1, 1];
            bytes.extend(fps.to_le_bytes());
            bytes.extend(120i32.to_le_bytes());
            dxgi(&bytes).unwrap()
        };
        assert_eq!(modes(116), [3, 1, 0]);
        assert_eq!(modes(120), [1, 1, 1]);
        assert_eq!(modes(121), [0, 0, 1]);
        assert!(dxgi(&[DXGI_MODE; 8]).is_none());
        assert!(dxgi(&[FRAME, 0, 0, 1, 1, 0, 1, 0]).is_none());
        assert_eq!(
            dxgi(&[FRAME, 0, 0, 1, 0, 0, 1, 0]).unwrap(),
            [REPAIR | OVERLAY]
        );
    }

    #[test]
    fn sdl_filters_and_feedback_stay_in_their_selected_passes() {
        assert_eq!(sdl(&[SDL, 0, 0, 1]).unwrap(), [0]);
        assert_eq!(sdl(&[SDL, 0, 1, 1]).unwrap(), [1]);
        assert_eq!(
            sdl(&[FRAME, 0, 0, 1, 1, 0, 1, 0]).unwrap(),
            [REPAIR | GATE | OVERLAY]
        );
        assert_eq!(sdl(&[FRAME, 1, 0, 1, 1, 1, 0, 1]).unwrap(), [STATS]);
        assert_eq!(sdl(&[FRAME, 0, 1, 1, 0, 0, 0, 0]).unwrap(), [0]);
        assert!(sdl(&[SDL, 2, 0, 0]).is_none());
        assert!(sdl(&[GRAPH, 0]).is_none());
    }

    #[test]
    fn graph_scale_matches_milliseconds_and_rejects_invalid_rows() {
        let mut bytes = sdl(&[GRAPH]).unwrap().try_into().unwrap();
        let scale = GraphScale::parse(bytes).unwrap();
        for us in (0..=65_000).chain([u32::MAX]) {
            assert_eq!(scale.height(us), (us / 1000).min(64) as u8);
        }
        bytes.copy_within(0..4, 4);
        assert!(GraphScale::parse(bytes).is_none());
        assert!(GraphScale::parse([0; GRAPH_BYTES]).is_none());
    }
}
