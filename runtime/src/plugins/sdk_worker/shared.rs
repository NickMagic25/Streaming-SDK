//! The backend owns one zero-grant SDK process for its command/session.
//! A bounded request ID table permits concurrent callers and out-of-order
//! responses. No client holds a global lock while waiting for a reply.
use super::{LIMIT, MAGIC, wire::*};
use crate::control::Result;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use vibeshine_sdk_sandbox::{Local, Sandbox, WorkerProcess};

#[path = "shared/transport.rs"]
mod transport;

struct Core {
    // Close the pipes or signal the mailboxes before SDK retirement.
    transport: transport::Transport,
    next: AtomicU32,
    process: Mutex<WorkerProcess<Local>>,
}
static CORE: Mutex<Option<Arc<Core>>> = Mutex::new(None);

pub(crate) fn shutdown() {
    drop(CORE.lock().unwrap().take());
}

impl Core {
    fn start() -> Result<Arc<Self>> {
        let (transport, requests, responses) = transport::Transport::pipes()?;
        #[cfg(target_os = "linux")]
        let (requests, responses) = (requests.into(), responses.into());
        #[cfg(windows)]
        let (mut transport, inherited, proof) = {
            use std::os::windows::io::{AsHandle, AsRawHandle};
            (
                transport,
                requests.as_raw_handle(),
                requests.as_handle().try_clone_to_owned()?,
            )
        };
        let process = Sandbox::new("core.tsuki", include_bytes!(env!("TSUKI_CORE_IMAGE")))
            .spawn(requests, responses)
            .map_err(|e| format!("cannot start SDK User core sandbox: {e}"))?;
        #[cfg(windows)]
        transport.connect(inherited, proof)?;
        Ok(Arc::new(Self {
            transport,
            next: AtomicU32::new(1),
            process: Mutex::new(process),
        }))
    }

    fn id(&self) -> Result<u32> {
        self.next
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| "core worker request limit reached".into())
    }

    fn exchange(
        &self,
        id: u32,
        lane: u8,
        op: u8,
        max: usize,
        mut bytes: Vec<u8>,
        after_write: Option<&mut dyn FnMut()>,
    ) -> Result<Vec<u8>> {
        let len = bytes
            .len()
            .checked_sub(HEADER)
            .ok_or("short core request")?;
        if len > LIMIT || max > LIMIT {
            return Err("oversized core request".into());
        }
        let seq = self.id()?;
        bytes[..4].copy_from_slice(&seq.to_le_bytes());
        bytes[4..8].copy_from_slice(&id.to_le_bytes());
        bytes[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        bytes[12..16].copy_from_slice(&(max as u32).to_le_bytes());
        bytes[16..HEADER].copy_from_slice(&[op, lane]);
        let budget = if op == OPEN {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(500)
        };
        match self
            .transport
            .call(seq, lane, bytes, max, budget, after_write)
        {
            Ok(Some(data)) => Ok(data),
            Ok(None) => Err("core role refused request".into()),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Err("core worker busy".into()),
            Err(e) => {
                self.transport.close();
                self.process
                    .lock()
                    .unwrap()
                    .retire_by(false, Instant::now() + Duration::from_millis(75));
                Err(format!("SDK core worker exchange failed: {e}").into())
            }
        }
    }
}

pub(super) struct Channel {
    core: Arc<Core>,
    id: u32,
    lane: u8,
    failed: bool,
    frame: Vec<u8>,
}
impl Channel {
    pub(super) fn open(owner: &'static str) -> Result<Self> {
        let core = {
            let mut slot = CORE.lock().unwrap();
            if slot.is_none() {
                *slot = Some(Core::start()?);
            }
            Arc::clone(slot.as_ref().unwrap())
        };
        let id = core.id()?;
        let lane = lane(owner);
        let mut frame = vec![0; HEADER];
        frame.extend_from_slice(owner.as_bytes());
        let frame = core.exchange(id, lane, OPEN, MAGIC.len(), frame, None)?;
        if frame != MAGIC {
            return Err("incompatible core worker".into());
        }
        if id == 1 {
            core.process.lock().unwrap().confirm();
            eprintln!("[plugins] core.tsuki: shared SDK User worker, no additional grants");
        }
        eprintln!("[plugins] {owner}: core channel {id}");
        Ok(Self {
            core,
            id,
            lane,
            failed: false,
            frame,
        })
    }

    pub(super) fn call(&mut self, data: &[u8], max: usize) -> Result<Vec<u8>> {
        self.call_ref(data, max)?;
        Ok(std::mem::take(&mut self.frame))
    }

    // A timing broker copies into its own fixed record before the next
    // call. Keep the transport buffer on this channel across frames.
    pub(super) fn call_ref(&mut self, data: &[u8], max: usize) -> Result<&[u8]> {
        self.call_during(data, max, None)
    }

    pub(super) fn call_during(
        &mut self,
        data: &[u8],
        max: usize,
        after_write: Option<&mut dyn FnMut()>,
    ) -> Result<&[u8]> {
        if data.len() > LIMIT || max > LIMIT {
            return Err("oversized core plugin exchange".into());
        }
        self.request(CALL, max, after_write, |bytes| {
            bytes.extend_from_slice(data);
            Ok(())
        })
    }

    // Encode variable-size requests directly after the transport header.
    // After sending the request, the reply can reuse its storage.
    pub(super) fn call_with(
        &mut self,
        max: usize,
        append: impl FnOnce(&mut Vec<u8>) -> Result<()>,
    ) -> Result<&[u8]> {
        self.request(CALL, max, None, append)
    }

    #[cfg(windows)]
    pub(super) fn plan_repair(&mut self, repair: &Self, data: &[u8], max: usize) -> Result<&[u8]> {
        if self.lane != VIDEO
            || repair.lane != VIDEO
            || repair.failed
            || !Arc::ptr_eq(&self.core, &repair.core)
            || self.id == repair.id
        {
            return Err("incompatible core timing channels".into());
        }
        self.request(PLAN_REPAIR, max, None, |bytes| {
            bytes.extend_from_slice(&repair.id.to_le_bytes());
            bytes.extend_from_slice(data);
            Ok(())
        })
    }

    fn request(
        &mut self,
        op: u8,
        max: usize,
        after_write: Option<&mut dyn FnMut()>,
        append: impl FnOnce(&mut Vec<u8>) -> Result<()>,
    ) -> Result<&[u8]> {
        if self.failed {
            return Err("core role stopped".into());
        }
        self.frame.resize(HEADER, 0);
        append(&mut self.frame)?;
        let result = self.core.exchange(
            self.id,
            self.lane,
            op,
            max,
            std::mem::take(&mut self.frame),
            after_write,
        );
        self.failed = result.is_err();
        self.frame = result?;
        Ok(&self.frame)
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        self.frame.resize(HEADER, 0);
        let _ = self.core.exchange(
            self.id,
            self.lane,
            CLOSE,
            0,
            std::mem::take(&mut self.frame),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    #[ignore = "requires the SDK sandbox runtime"]
    fn shared_worker_matches_native() -> Result<()> {
        let mut control = Channel::open("core.launcher-ui")?;
        let mut video = Channel::open("core.grayscale")?;
        let mut audio = Channel::open("core.opus-sdl")?;
        let mut unconfigured = Channel::open("core.opus-sdl")?;
        for other in [&video, &audio, &unconfigured] {
            assert!(Arc::ptr_eq(&control.core, &other.core));
        }
        let format = [b'F', 0x80, 0xbb, 0, 0, 240, 0, 240, 0, 1, 1, 0, 1];
        assert_eq!(audio.call(&format, 1)?, [1]);
        assert!(unconfigured.call(b"P", 964).is_err());
        assert!(unconfigured.call(&format, 1).is_err());
        thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..48 {
                    assert_eq!(audio.call(b"P", 964).unwrap().len(), 964);
                }
            });
            scope.spawn(|| {
                for shade in 0..48 {
                    assert_eq!(
                        video
                            .call(&[shade], super::super::grayscale::TABLE_BYTES)
                            .unwrap(),
                        super::super::grayscale::request(&[shade]).unwrap()
                    );
                }
            });
            for _ in 0..48 {
                assert_eq!(control.call(b"launcher-ui/1\n", 40).unwrap().len(), 40);
            }
        });
        Ok(())
    }
}
