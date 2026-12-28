//! One bounded, half-duplex frame per lane. Atomic flags transfer ownership
//! and events wake blocked peers. Never borrow a peer-writable frame.
use std::{
    io,
    os::windows::io::{AsRawHandle, OwnedHandle},
    ptr,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Memory::{FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile},
        Threading::{SetEvent, SignalObjectAndWait, WaitForSingleObject},
    },
};

pub const OFFER_SIZE: usize = 2 * 3 * size_of::<u64>();
const CAPACITY: usize = super::LIMIT + super::HEADER;
// Two independent flags, then the byte count and frame. At most one
// request and its corresponding reply can be outstanding per lane.
const IDLE: u32 = 0;
const WAITING: u32 = 1;
const READY: u32 = 2;
pub const SIZE: usize = 12 + CAPACITY;
pub struct Mailbox {
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    outgoing: usize,
    cadence: Cadence,
    send: OwnedHandle,
    receive: OwnedHandle,
}

// A few queries after a frame wakeup often run on the same logical CPU.
// Spinning there delays the peer. Only poll after three short intervals
// in succession, when a sustained stream can amortize the switch.
#[derive(Default)]
struct Cadence {
    previous: Option<Instant>,
    short_intervals: u8,
}

impl Cadence {
    fn polling(&mut self, now: Instant) -> bool {
        let close = self
            .previous
            .replace(now)
            .is_some_and(|t| now.duration_since(t) < Duration::from_micros(100));
        self.short_intervals = if close {
            self.short_intervals.saturating_add(1)
        } else {
            0
        };
        self.short_intervals >= 3
    }
}

// SAFETY: each view has a single local owner. Access requires exclusive
// ownership and all frame contents are copied before interpretation.
unsafe impl Send for Mailbox {}
impl Drop for Mailbox {
    fn drop(&mut self) {
        // SAFETY: map created exactly one view, never handed out.
        unsafe {
            UnmapViewOfFile(self.view);
        }
    }
}

impl Mailbox {
    pub fn map(
        host: bool,
        mapping: &OwnedHandle,
        send: OwnedHandle,
        receive: OwnedHandle,
    ) -> io::Result<Self> {
        // SAFETY: require the entire fixed view, regardless of peer input.
        let view = unsafe { MapViewOfFile(mapping.as_raw_handle(), FILE_MAP_WRITE, 0, 0, SIZE) };
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            view,
            outgoing: usize::from(host),
            cadence: Cadence::default(),
            send,
            receive,
        })
    }

    pub fn put(&mut self, frame: &[u8]) -> io::Result<()> {
        if frame.len() > CAPACITY {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: the private source cannot alias the mapped region.
        // The mapping is page aligned and spans the prefix and payload.
        unsafe {
            let p = self.view.Value.cast::<u32>().add(2);
            ptr::copy_nonoverlapping(frame.as_ptr(), p.add(1).cast(), frame.len());
            p.write_volatile(frame.len() as u32);
        }
        Ok(())
    }

    // Copy the fixed header and variable payload directly into private
    // storage. An empty frame is the orderly shutdown marker.
    pub fn take<const N: usize>(
        &mut self,
        buf: &mut Vec<u8>,
        max: usize,
    ) -> io::Result<Option<[u8; N]>> {
        // SAFETY: snapshot the length once. Neither another write by the
        // peer nor a conflicting inner header can change our copy bounds.
        unsafe {
            let p = self.view.Value.cast::<u32>().add(2);
            let n = p.read_volatile() as usize;
            if n == 0 {
                return Ok(None);
            }
            if n > CAPACITY || n < N || n - N > max {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut head = [0; N];
            let data = p.add(1).cast::<u8>();
            ptr::copy_nonoverlapping(data, head.as_mut_ptr(), N);
            buf.clear();
            buf.reserve(n - N);
            ptr::copy_nonoverlapping(data.add(N), buf.as_mut_ptr(), n - N);
            buf.set_len(n - N);
            Ok(Some(head))
        }
    }

    fn flag(&self, index: usize) -> &AtomicU32 {
        // SAFETY: the first two naturally aligned words of this zero-filled
        // mapping are dedicated to interprocess atomic accesses.
        unsafe { &*self.view.Value.cast::<AtomicU32>().add(index) }
    }

    fn publish(&self) -> io::Result<bool> {
        match self.flag(self.outgoing).swap(READY, Ordering::Release) {
            IDLE => Ok(false),
            WAITING => Ok(true),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn signal(&self) -> io::Result<()> {
        // SAFETY: the event is live throughout this operation.
        if self.publish()? && unsafe { SetEvent(self.send.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn wait(&mut self, signal: bool, ms: u32) -> io::Result<()> {
        let now = Instant::now();
        let burst = self.cadence.polling(now);
        // On a cold call the blocked peer cannot reply until signaled.
        // Register our wait first and perform both operations in one call.
        let wake = if signal && burst {
            self.signal()?;
            false
        } else {
            signal && self.publish()?
        };
        let incoming = self.flag(1 - self.outgoing);
        // Skip the kernel handoff for back-to-back queries only. At
        // ordinary frame/audio intervals go straight to the blocking wait.
        if burst {
            for _ in 0..128 {
                if incoming.load(Ordering::Relaxed) != IDLE
                    || now.elapsed() >= Duration::from_micros(12)
                {
                    break;
                }
                std::hint::spin_loop();
            }
        }
        // Either consume a posted frame or atomically register a waiter.
        // A racing sender sees WAITING and leaves a signal on the event.
        match incoming.compare_exchange(IDLE, WAITING, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => {
                // SAFETY: distinct private auto-reset events remain live.
                let status = unsafe {
                    let recv = self.receive.as_raw_handle();
                    if wake {
                        SignalObjectAndWait(self.send.as_raw_handle(), recv, ms, 0)
                    } else {
                        WaitForSingleObject(recv, ms)
                    }
                };
                match status {
                    WAIT_OBJECT_0 => {}
                    WAIT_TIMEOUT => return Err(io::ErrorKind::TimedOut.into()),
                    _ => return Err(io::Error::last_os_error()),
                }
            }
            Err(READY) if !wake => {}
            Err(_) => return Err(io::ErrorKind::InvalidData.into()),
        }
        if incoming.swap(IDLE, Ordering::Acquire) != READY {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn polling_requires_sustained_traffic_and_resets_after_idle() {
    let mut cadence = Cadence::default();
    let start = Instant::now();
    let mut poll = |us| cadence.polling(start + Duration::from_micros(us));
    for t in [0, 20, 40] {
        assert!(!poll(t));
    }
    assert!(poll(60));
    assert!(poll(80));
    for t in [180, 200, 220] {
        assert!(!poll(t));
    }
    assert!(poll(240));
    assert!(!poll(8333));
}
