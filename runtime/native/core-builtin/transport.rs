//! Transport selection before launch, then numeric RTSP negotiation. The
//! worker has no sockets, launch tickets, peer identities, or SDP text.

const PLAN: u8 = 1;
const OFFER: u8 = 2;
const OFFER_SIZE: usize = 14;
const STEREO: [u8; 4] = [1, 1, 0, 1];

pub struct Capabilities {
    pub sunshine: bool,
    pub pyro: bool,
    pub extensions: [bool; 7],
    pub audio: bool,
    pub mapped: bool,
}

impl Capabilities {
    pub fn encode(&self) -> [u8; 12] {
        let mut bytes = [0; 12];
        bytes[..5].copy_from_slice(&[
            PLAN,
            self.sunshine.into(),
            self.pyro.into(),
            self.audio.into(),
            self.mapped.into(),
        ]);
        bytes[5..].copy_from_slice(&self.extensions.map(u8::from));
        bytes
    }

    /// Reject a downgrade, an incompatible transport or changes to which
    /// sink actually opened. No other worker-supplied flags reach common-c.
    pub fn plan(&self, reply: &[u8]) -> Option<(bool, i32)> {
        let &[extended @ 0..=1, audio @ 0..=2] = reply else {
            return None;
        };
        let extended = extended == 1;
        if self.pyro && !extended
            || extended && !self.sunshine
            || self.sunshine && !self.pyro && extended != self.extensions.contains(&true)
            || (audio != 0) != self.audio
            || (audio == 2) != self.mapped
        {
            return None;
        }
        Some((extended, audio.into()))
    }
}

pub struct Media {
    pub profile: i32,
    pub hdr: bool,
    pub full_range: bool,
    pub bitrate: u32,
    pub channels: u8,
    pub encrypted_video: bool,
    pub encrypted_audio: bool,
}

pub struct Parameters {
    pub format: u32,
    pub packet_size: u32,
    pub bitrate: u32,
    pub color: u32,
    pub features: u32,
    pub mapping: Vec<u8>,
}

impl Media {
    pub fn encode(&self) -> Vec<u8> {
        let mut input = vec![
            OFFER,
            self.channels,
            self.hdr.into(),
            self.full_range.into(),
            self.encrypted_video.into(),
            self.encrypted_audio.into(),
        ];
        input.extend_from_slice(&self.profile.to_le_bytes());
        input.extend_from_slice(&self.bitrate.to_le_bytes());
        input
    }

    /// The broker constructs attribute names and retains sole control of
    /// encryption. Constrain both the wire values and the Opus ABI inputs.
    pub fn parameters(&self, offer: &[u8], reply: &[u8]) -> Option<Parameters> {
        let candidates = offer.get(OFFER_SIZE..)?;
        let (header, mapping) = reply.split_first_chunk::<9>()?;
        let [format, color, features, a, b, c, d, e, f] = *header;
        let packet_size = u32::from(u16::from_le_bytes([a, b]));
        let bitrate = u32::from_le_bytes([c, d, e, f]);
        if format != codec(self.profile)?
            || color != (if self.hdr { 4 } else { 2 }) | u8::from(self.full_range)
            || features != if self.encrypted_audio { 0xa7 } else { 0x87 }
            || packet_size != if self.encrypted_video { 992 } else { 1024 }
            || !(1..=self.bitrate.min(100_000)).contains(&bitrate)
            || !valid_map(self.channels, mapping)
            || (self.channels == 2 && mapping != STEREO)
            || (self.channels != 2 && !candidates.chunks_exact(mapping.len()).any(|v| v == mapping))
        {
            return None;
        }
        Some(Parameters {
            format: format.into(),
            packet_size,
            bitrate,
            color: color.into(),
            features: features.into(),
            mapping: mapping.to_vec(),
        })
    }
}

fn codec(profile: i32) -> Option<u8> {
    match profile {
        1 | 4 => Some(0),
        0x100 | 0x200 | 0x400 | 0x800 => Some(1),
        0x1000 | 0x2000 | 0x4000 | 0x8000 => Some(2),
        0x10000 | 0x20000 | 0x40000 | 0x80000 => Some(3), // PyroWave uses its negotiated dialect.
        _ => None,
    }
}

fn valid_map(channels: u8, map: &[u8]) -> bool {
    let [streams, coupled, indices @ ..] = map else {
        return false;
    };
    (1..=16).contains(&channels)
        && indices.len() == usize::from(channels)
        && streams.checked_add(*coupled) == Some(channels)
        && streams >= coupled
        && indices.iter().all(|&index| index < channels)
}

pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    if let [PLAN, sunshine, pyro, audio, mapped, flags @ ..] = input {
        if flags.len() != 7
            || input[1..].iter().any(|&v| v > 1)
            || mapped > audio
            || pyro > sunshine
        {
            return None;
        }
        let extended = *sunshine == 1 && (*pyro == 1 || flags.contains(&1));
        return Some(vec![extended.into(), audio + mapped]);
    }
    let (header, offers) = input.split_first_chunk::<OFFER_SIZE>()?;
    let [op, channels, hdr, full, video, audio] = *header.first_chunk::<6>()?;
    if op != OFFER || !(1..=16).contains(&channels) || (hdr | full | video | audio) > 1 {
        return None;
    }
    let format = codec(i32::from_le_bytes(header[6..10].try_into().ok()?))?;
    let bitrate = u32::from_le_bytes(header[10..].try_into().ok()?).checked_mul(4)? / 5;
    let packet_size = if video == 1 { 992u16 } else { 1024 };
    let mut reply = vec![
        format,
        (if hdr == 1 { 4 } else { 2 }) | full,
        if audio == 1 { 0xa7 } else { 0x87 },
    ];
    reply.extend_from_slice(&packet_size.to_le_bytes());
    reply.extend_from_slice(&bitrate.min(100_000).to_le_bytes());
    if channels == 2 {
        if !offers.is_empty() {
            return None;
        }
        reply.extend_from_slice(&STEREO);
    } else {
        let mut candidates = offers.chunks_exact(usize::from(channels) + 2);
        if !candidates.remainder().is_empty() {
            return None;
        }
        let Some(mapping) = candidates.find(|map| valid_map(channels, map)) else {
            return Some(vec![]);
        };
        reply.extend_from_slice(mapping);
    }
    Some(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_only_an_eligible_route_and_open_sink() {
        let mut caps = Capabilities {
            sunshine: true,
            pyro: false,
            extensions: [false; 7],
            audio: false,
            mapped: false,
        };
        let selected = |caps: &Capabilities| caps.plan(&request(&caps.encode())?);
        assert_eq!(selected(&caps), Some((false, 0)));
        assert!(caps.plan(&[1, 0]).is_none());
        caps.audio = true;
        for index in 0..7 {
            caps.extensions[index] = true;
            assert_eq!(selected(&caps), Some((true, 1)));
            assert!(caps.plan(&[0, 1]).is_none());
            caps.extensions[index] = false;
        }
        caps.mapped = true;
        caps.pyro = true;
        assert_eq!(selected(&caps), Some((true, 2)));
        assert!(caps.plan(&[1, 1]).is_none());
        caps.sunshine = false;
        assert!(selected(&caps).is_none());
        caps.pyro = false;
        caps.extensions.fill(true);
        assert_eq!(selected(&caps), Some((false, 2)));
        assert!(caps.plan(&[1, 2]).is_none());
        caps.audio = false;
        assert!(selected(&caps).is_none());
    }

    fn stereo() -> Media {
        Media {
            profile: 1,
            hdr: false,
            full_range: false,
            bitrate: 8000,
            channels: 2,
            encrypted_video: false,
            encrypted_audio: false,
        }
    }

    #[test]
    fn stereo_parameters_respect_codec_and_encryption() {
        for (profile, format) in [(1, 0), (0x200, 1), (0x8000, 2), (0x10000, 3)] {
            let media = Media {
                profile,
                ..stereo()
            };
            let offer = media.encode();
            let reply = request(&offer).unwrap();
            let p = media.parameters(&offer, &reply).unwrap();
            assert_eq!((p.format, p.color, p.features), (format, 2, 0x87));
            assert_eq!((p.packet_size, p.bitrate), (1024, 6400));
            assert_eq!(p.mapping, STEREO);
            for index in [0, 1, 2, 3, 8, 12] {
                let mut forged = reply.clone();
                forged[index] ^= 1;
                assert!(media.parameters(&offer, &forged).is_none());
            }
        }
        let mut offer = stereo().encode();
        assert!(request(&offer[..offer.len() - 1]).is_none());
        offer[2] = 2;
        assert!(request(&offer).is_none());
        let unsupported = Media {
            profile: 0x300,
            ..stereo()
        };
        assert!(request(&unsupported.encode()).is_none());
    }

    #[test]
    fn surround_uses_first_compatible_mapping_and_rejects_inventions() {
        let media = Media {
            profile: 0x40000,
            hdr: true,
            full_range: true,
            bitrate: 200_000,
            channels: 6,
            encrypted_video: true,
            encrypted_audio: true,
        };
        let mut offer = media.encode();
        offer.extend([4, 2, 0, 1, 2, 3, 4, 6]); // out of bounds
        assert!(request(&offer).unwrap().is_empty());
        offer.extend([4, 2, 0, 1, 2, 3, 4, 5]);
        let mut reply = request(&offer).unwrap();
        let p = media.parameters(&offer, &reply).unwrap();
        assert_eq!((p.format, p.color, p.features), (3, 5, 0xa7));
        assert_eq!((p.packet_size, p.bitrate), (992, 100_000));
        assert_eq!(p.mapping, [4, 2, 0, 1, 2, 3, 4, 5]);
        reply.swap(11, 12);
        assert!(media.parameters(&offer, &reply).is_none());
        offer.pop();
        assert!(request(&offer).is_none());
    }
}
