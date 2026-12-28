//! Main-thread consumer of the SDK shared_texture v1 protocol.
use super::*;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpStream},
    os::windows::io::{FromRawHandle, OwnedHandle},
};

const ENV: &str = "AMATERASU_LOCAL_VIDEO_V1";

pub(crate) fn size(mode: Mode) -> Option<Mode> {
    let value = std::env::var(ENV).ok()?;
    let size = value.rsplit_once(':')?.1;
    let mode = Mode::parse(&format!("{size}x{}", mode.fps)).ok()?;
    (mode.width >= 640
        && mode.height >= 480
        && mode.width.is_multiple_of(2)
        && mode.height.is_multiple_of(2))
    .then_some(mode)
}

impl Providers {
    pub(crate) fn local_supported(&self, profile: Profile) -> bool {
        self.decoder.is_none()
            && self.renderer.is_none()
            && self.filters.is_empty()
            && self
                .post
                .iter()
                .all(|layer| layer.dxgi_desaturation().is_some())
            && profile.0 < 0x10000
            && !profile.ten()
            && !profile.full()
            && !profile.1
    }
}

pub(crate) struct Channel {
    socket: TcpStream,
    proof: Option<[u8; 16]>,
    count: u64,
}

impl Channel {
    pub(crate) fn open(mode: Mode, key: &[u8]) -> Option<Self> {
        let value = std::env::var(ENV).ok()?;
        let connect = || -> Result<Self> {
            if size(mode) != Some(mode) {
                return Err("render size differs from launcher".into());
            }
            let mut parts = value.split(':');
            let port = parts.next().ok_or("missing port")?.parse::<u16>()?;
            let token = hex::decode(parts.next().ok_or("missing token")?)?;
            if token.len() != 32 {
                return Err("invalid local video capability".into());
            }
            let timeout = Duration::from_millis(250);
            let mut socket =
                TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), timeout)?;
            socket.set_read_timeout(Some(timeout))?;
            socket.set_write_timeout(Some(timeout))?;
            socket.set_nodelay(true)?;
            let mut proof = openssl::sha::Sha256::new();
            proof.update(&token);
            proof.update(hex::encode(key).as_bytes());
            let proof = proof.finish();
            socket.write_all(&proof[..16])?;
            Ok(Self {
                socket,
                proof: Some(proof[16..].try_into().unwrap()),
                count: 0,
            })
        };
        connect()
            .map_err(|_| {
                eprintln!("[local video] launcher handoff unavailable, using encoded video")
            })
            .ok()
    }

    fn packet<const N: usize>(&mut self) -> io::Result<Option<[u8; N]>> {
        // Do not block the input loop when the game has no fresh picture.
        self.socket.set_nonblocking(true)?;
        let mut data = [0; N];
        let first = self.socket.read(&mut data);
        self.socket.set_nonblocking(false)?;
        let n = match first {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            other => other?,
        };
        self.socket.read_exact(&mut data[n..])?;
        Ok(Some(data))
    }

    pub(crate) fn pump(&mut self, playback: &mut Playback<'_>) -> Result<bool> {
        match self.step(playback) {
            Err(error) if self.count == 0 => {
                crate::incident::warn(
                    "video.local.open",
                    "Shared D3D11 video unavailable",
                    error,
                    "Continuing with encoded playback",
                );
                Err(io::Error::from(io::ErrorKind::ConnectionReset).into())
            }
            Err(error) if self.count > 1 => {
                Err(format!("Shared D3D11 playback ended ({error})").into())
            }
            result => result,
        }
    }

    fn step(&mut self, playback: &mut Playback<'_>) -> Result<bool> {
        let mode = playback.decoder.mode;
        if let Some(proof) = self.proof {
            // Proof can arrive long before the seat produces its first frame.
            if let Some(received) = self.packet::<16>()? {
                if !openssl::memcmp::eq(&received, &proof) {
                    return Err(io::Error::from(io::ErrorKind::ConnectionReset).into());
                }
                self.proof = None;
            }
            return Ok(false);
        }
        if self.count == 0 {
            let Some(offer) = self.packet::<20>()? else {
                return Ok(false);
            };
            let raw = u64::from_le_bytes(offer[4..12].try_into().unwrap());
            if &offer[..4] != b"DXV1" || raw == 0 || raw == u64::MAX {
                return Err(io::Error::from(io::ErrorKind::ConnectionReset).into());
            }
            // SAFETY: the authenticated broker duplicated one owned handle into
            // this process. Close it immediately after importing the texture.
            let handle = unsafe { OwnedHandle::from_raw_handle(usize::try_from(raw)? as _) };
            let gray = playback
                .post
                .first()
                .and_then(|p| p.dxgi_desaturation())
                .unwrap_or(0);
            let ok = offer[12..16] == mode.width.to_le_bytes()
                && offer[16..] == mode.height.to_le_bytes()
                && playback.renderer.shared_texture(&handle, gray);
            self.socket.write_all(&[ok.into()])?;
            if !ok {
                return Err("DXGI rejected the shared texture or render size".into());
            }
            self.count = 1;
            return Ok(false);
        }
        let Some(picture) = self.packet::<16>()? else {
            return Ok(false);
        };
        let sequence = u64::from_le_bytes(picture[..8].try_into().unwrap());
        let stamp = u64::from_le_bytes(picture[8..].try_into().unwrap());
        if !playback.renderer.acquire_shared() {
            return Err("could not acquire local D3D11 picture".into());
        }
        let now = unsafe { ml_frame_clock() };
        let meta = FrameMeta {
            tags: [(sequence as u32).max(1), 0, 0, 0],
            receive_us: now,
            capture_host_us: stamp / 1000,
            ..Default::default()
        };
        let frame = Frame(Vec::new(), meta, playback.decoder.profile, mode, now, None);
        let before = playback.frames.len();
        let presented = playback.stats.presented;
        let result = playback.present_frame(self.count, frame);
        playback.frames.truncate(before);
        let released = playback.renderer.release_shared();
        result?;
        if !released {
            return Err("could not release local D3D11 picture".into());
        }
        let mut completed = [0; 17];
        completed[..16].copy_from_slice(&picture);
        // A busy swap chain may decline before the draw passes. Tell the
        // broker to recycle the untouched source without displaying it.
        completed[16] = u8::from(playback.stats.presented != presented);
        self.socket.write_all(&completed)?;
        self.count += 1;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Cpu;
    impl PostProcess for Cpu {
        fn apply(&mut self, _: &mut Frame) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn shared_dxgi_requires_supported_plugins_and_profile() {
        let mut providers = Providers::default();
        assert!(providers.local_supported(Profile::H264));
        for name in ["pyrowave", "av110-hdr", "hevc-444", "hevc10"] {
            assert!(!providers.local_supported(Profile::parse(name).unwrap()));
        }
        providers.post.push(Box::new(Cpu));
        assert!(!providers.local_supported(Profile::H264));
    }
}
