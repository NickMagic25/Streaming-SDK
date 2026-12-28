//! GameStream session negotiation. Only a mask of permitted profiles and
//! media options enter this worker. Neither host identities nor launch
//! credentials are part of this protocol.

pub const PROFILES: [&str; 5] = ["h264", "hevc", "hevc10", "av1", "av110"];

#[derive(Clone, Copy)]
pub struct Offer {
    /// An explicit profile occupies slot 0 alone. Automatic negotiation uses
    /// the advertised subset of PROFILES.
    pub eligible: u8,
    pub pyro: bool,
    pub pace: i32,
    pub bitrate: Option<u64>,
    pub mapped: bool,
    pub stereo: bool,
}

#[derive(Debug, PartialEq)]
pub enum Sink {
    None,
    Stereo,
    Mapped,
}

#[derive(Debug, PartialEq)]
pub struct Selection {
    pub index: usize,
    pub bitrate: i32,
    pub sink: Sink,
}

fn requested_bitrate(pyro: bool, rate: u64) -> Option<i32> {
    let (step, max) = if pyro {
        (5000, 3_000_000)
    } else {
        (500, 500_000)
    };
    ((step..=max).contains(&rate) && rate.is_multiple_of(step)).then_some(rate as i32)
}

impl Offer {
    pub fn encode(self) -> [u8; 17] {
        let mut input = [0; 17];
        input[0] = self.eligible;
        input[1] = self.pyro.into();
        input[2] = self.mapped.into();
        input[3] = self.stereo.into();
        input[4] = self.bitrate.is_some().into();
        input[5..9].copy_from_slice(&self.pace.to_le_bytes());
        input[9..].copy_from_slice(&self.bitrate.unwrap_or_default().to_le_bytes());
        input
    }

    /// Broker check. A reply may only choose an offered slot, use the
    /// requested rate or its fixed default, and open the requested sink.
    pub fn selection(self, reply: &[u8]) -> Result<Selection, &'static str> {
        const INVALID: &str = "invalid GameStream session worker reply";
        let (index, sink, rate) = match reply {
            [1] => return Err("host does not advertise the requested video profile"),
            [2] => return Err("packet pace requires PyroWave and 0–9999 Mbps"),
            [3] => return Err("bitrate is out of range for requested codec"),
            [0, index, sink, rate @ ..] => (usize::from(*index), *sink, rate),
            _ => return Err(INVALID),
        };
        let bitrate = i32::from_le_bytes(rate.try_into().map_err(|_| INVALID)?);
        let permitted_rate = match self.bitrate {
            Some(rate) => requested_bitrate(self.pyro, rate).ok_or(INVALID)?,
            None => 8000,
        };
        if index >= PROFILES.len()
            || self.eligible & (1 << index) == 0
            || bitrate != permitted_rate
            || !(0..=if self.pyro { 9999 } else { 0 }).contains(&self.pace)
        {
            return Err(INVALID);
        }
        let sink = match (sink, self.mapped, self.stereo) {
            (0, false, false) => Sink::None,
            (1, false, true) => Sink::Stereo,
            (2, true, _) => Sink::Mapped,
            _ => return Err(INVALID),
        };
        Ok(Selection {
            index,
            bitrate,
            sink,
        })
    }
}

pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    let (header, rate) = input.split_first_chunk::<9>()?;
    let [eligible, pyro, mapped, stereo, requested, a, b, c, d] = *header;
    if [pyro, mapped, stereo, requested].iter().any(|v| *v > 1)
        || eligible >> PROFILES.len() != 0
        || pyro == 1 && eligible > 1
    {
        return None;
    }
    let pace = i32::from_le_bytes([a, b, c, d]);
    let rate = u64::from_le_bytes(rate.try_into().ok()?);
    // Prefer 10-bit profiles first, then AV1, HEVC, H.264.
    let Some(index) = [4u8, 2, 3, 1, 0]
        .into_iter()
        .find(|i| eligible & (1 << i) != 0)
    else {
        return Some(vec![1]);
    };
    if !(0..=9999).contains(&pace) || (pace != 0 && pyro == 0) {
        return Some(vec![2]);
    }
    let bitrate = if requested == 1 {
        let Some(rate) = requested_bitrate(pyro == 1, rate) else {
            return Some(vec![3]);
        };
        rate
    } else {
        8000
    };
    let mut reply = vec![0, index, if mapped == 1 { 2 } else { stereo }];
    reply.extend_from_slice(&bitrate.to_le_bytes());
    Some(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: Offer = Offer {
        eligible: 1,
        pyro: false,
        pace: 0,
        bitrate: None,
        mapped: false,
        stereo: false,
    };

    fn plan(offer: Offer) -> Result<Selection, &'static str> {
        offer.selection(&request(&offer.encode()).unwrap())
    }

    #[test]
    fn priority_uses_only_advertised_candidates() {
        for (mask, index) in [(31, 4), (15, 2), (11, 3), (3, 1), (1, 0)] {
            assert_eq!(
                plan(Offer {
                    eligible: mask,
                    ..BASE
                })
                .unwrap()
                .index,
                index
            );
        }
        assert!(
            plan(Offer {
                eligible: 0,
                ..BASE
            })
            .is_err()
        );
    }

    #[test]
    fn bitrate_pacing_and_audio_mode_are_negotiated_together() {
        let pyro = Offer {
            pyro: true,
            pace: 9999,
            mapped: true,
            stereo: true,
            ..BASE
        };
        assert_eq!(
            plan(pyro).unwrap(),
            Selection {
                index: 0,
                bitrate: 8000,
                sink: Sink::Mapped
            }
        );
        assert!(
            plan(Offer {
                bitrate: Some(8000),
                ..pyro
            })
            .is_err()
        );
        assert!(
            plan(Offer {
                pace: 10000,
                ..pyro
            })
            .is_err()
        );
        assert!(plan(Offer { pace: 1, ..BASE }).is_err());
        assert!(
            plan(Offer {
                bitrate: Some(u64::MAX),
                ..BASE
            })
            .is_err()
        );
        assert_eq!(
            plan(Offer {
                stereo: true,
                ..BASE
            })
            .unwrap()
            .sink,
            Sink::Stereo
        );
    }

    #[test]
    fn malformed_requests_and_expanded_replies_are_rejected() {
        assert!(request(&[0; 16]).is_none());
        assert!(request(&[255; 17]).is_none());
        let reply = request(&BASE.encode()).unwrap();
        let invalid = Offer {
            pyro: true,
            bitrate: Some(8000),
            ..BASE
        };
        assert!(invalid.selection(&reply).is_err());
        assert!(BASE.selection(&reply[..6]).is_err());
        for byte in 0..reply.len() {
            let mut changed = reply.clone();
            changed[byte] ^= 1;
            assert!(BASE.selection(&changed).is_err());
        }
    }
}
