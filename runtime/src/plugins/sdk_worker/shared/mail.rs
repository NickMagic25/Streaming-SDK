//! Windows SDK startup uses private pipes. Upgrade both lanes together
//! before opening any roles. A failed negotiation retains the same sandbox.
use super::super::{HEADER, LIMIT};
use super::*;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{CompareObjectHandles, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Memory::{CreateFileMappingW, PAGE_READWRITE, SECTION_MAP_READ, SECTION_MAP_WRITE},
        Threading::{
            CreateEventW, EVENT_MODIFY_STATE, GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE,
            SYNCHRONIZATION_SYNCHRONIZE,
        },
    },
};
#[path = "../../../../native/core-builtin/mailbox.rs"]
mod mailbox;
use mailbox::{Mailbox, OFFER_SIZE};

unsafe fn owned(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: all callers pass a new owned handle or null.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

fn duplicate(from: HANDLE, handle: HANDLE, to: HANDLE, access: u32) -> io::Result<HANDLE> {
    let mut h = null_mut();
    // SAFETY: the output is one writable handle. Never close the source.
    if unsafe { DuplicateHandle(from, handle, to, &mut h, access, 0, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(h)
}

fn objects() -> io::Result<[OwnedHandle; 3]> {
    // SAFETY: anonymous objects with no inheritable handles. Each event
    // starts non-signaled and is reset by one successful wait.
    unsafe {
        Ok([
            owned(CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null(),
                PAGE_READWRITE,
                0,
                mailbox::SIZE as u32,
                null(),
            ))?,
            owned(CreateEventW(null(), 0, 0, null()))?,
            owned(CreateEventW(null(), 0, 0, null()))?,
        ])
    }
}

fn offer(
    pid: u32,
    inherited: RawHandle,
    proof: OwnedHandle,
    handles: &mut [u8; OFFER_SIZE],
) -> io::Result<[Mailbox; 2]> {
    // The PID is untrusted. The SDK preserves the numeric value of the
    // inherited pipe. Compare a zero-access copy with our retained reference
    // before transferring anything, and keep the process pinned throughout.
    if pid == 0 || pid == std::process::id() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // SAFETY: only fresh kernel handles are adopted locally. The worker
    // receives and closes any partial set even if a later duplicate fails.
    unsafe {
        let process = owned(OpenProcess(PROCESS_DUP_HANDLE, 0, pid))?;
        let child = process.as_raw_handle();
        let host = GetCurrentProcess();
        let copy = owned(duplicate(child, inherited, host, 0)?)?;
        if CompareObjectHandles(copy.as_raw_handle(), proof.as_raw_handle()) == 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let video = objects()?;
        let audio = objects()?;
        let map = |[mapping, send, receive]: &[OwnedHandle; 3]| {
            Mailbox::map(true, mapping, send.try_clone()?, receive.try_clone()?)
        };
        let slots = [map(&video)?, map(&audio)?];
        let rights = [
            SECTION_MAP_READ | SECTION_MAP_WRITE,
            SYNCHRONIZATION_SYNCHRONIZE,
            EVENT_MODIFY_STATE,
        ];
        for ((obj, access), out) in video
            .iter()
            .chain(&audio)
            .zip(rights.into_iter().cycle())
            .zip(handles.chunks_exact_mut(8))
        {
            let h = duplicate(host, obj.as_raw_handle(), child, access)?;
            out.copy_from_slice(&(h as usize as u64).to_le_bytes());
        }
        Ok(slots)
    }
}

pub(super) struct Slot {
    endpoint: Option<Mailbox>,
    // The caller can release the slot during an upload. Another caller
    // may then collect that reply before submitting its own request.
    flight: Option<(u32, usize, Instant)>,
}
impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(slot) = &mut self.endpoint {
            let _ = slot.put(&[]).and_then(|_| slot.signal());
        }
    }
}

impl Transport {
    pub(in super::super) fn connect(
        &mut self,
        inherited: RawHandle,
        proof: OwnedHandle,
    ) -> io::Result<()> {
        let state = self.state.get_mut().unwrap();
        let stream = &mut state.streams[0];
        let reader = stream.reader.as_mut().unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        reader.get_mut().until = until;
        let mut pid = [0; 4];
        reader.read_exact(&mut pid)?;
        let mut handles = [0; OFFER_SIZE];
        let proposal = offer(u32::from_le_bytes(pid), inherited, proof, &mut handles);
        let mut data = handles.as_slice();
        while !data.is_empty() {
            let n = stream.writer.as_mut().unwrap().write(data, until)?;
            data = &data[n..];
        }
        let mut ack = [0];
        reader.read_exact(&mut ack)?;
        if ack == [0] {
            eprintln!("[plugins] core.tsuki: using SDK pipes");
            return Ok(());
        }
        if ack != [1] {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for (stream, endpoint) in state.streams.iter_mut().zip(proposal?) {
            stream.slot = Some(Slot {
                endpoint: Some(endpoint),
                flight: None,
            });
        }
        eprintln!("[plugins] core.tsuki: shared memory");
        Ok(())
    }

    pub(super) fn exchange<'a>(
        &'a self,
        mut state: MutexGuard<'a, State>,
        stream: usize,
        seq: u32,
        max: usize,
        mut bytes: Vec<u8>,
        until: Instant,
        mut after_write: Option<&mut dyn FnMut()>,
    ) -> io::Result<Option<Vec<u8>>> {
        state.pending.insert(seq, Pending::Queued);
        loop {
            if state.closed {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if let Some(Pending::Ready(reply)) = state.pending.get_mut(&seq) {
                remaining(until)?;
                let reply = reply.take();
                state.pending.remove(&seq);
                return Ok(reply);
            }
            let slot = state.streams[stream].slot.as_mut().unwrap();
            let Some(mut endpoint) = slot.endpoint.take() else {
                state = self.wait(state, until)?;
                continue;
            };
            let flight = slot.flight.take();
            drop(state);
            if flight.is_none() {
                remaining(until)?;
                endpoint.put(&bytes)?;
                if let Some(run) = after_write.take() {
                    endpoint.signal()?;
                    state = self.state.lock().unwrap();
                    let slot = state.streams[stream].slot.as_mut().unwrap();
                    slot.flight = Some((seq, max, until));
                    slot.endpoint = Some(endpoint);
                    self.changed.notify_all();
                    drop(state);
                    run();
                    state = self.state.lock().unwrap();
                    continue;
                }
            }
            let (id, limit, deadline) = flight.unwrap_or((seq, max, until));
            let ms = remaining(until.min(deadline))?
                .as_nanos()
                .div_ceil(1_000_000)
                .min(u128::from(u32::MAX - 1));
            endpoint.wait(flight.is_none(), ms as u32)?;
            let mut frame = if id == seq {
                std::mem::take(&mut bytes)
            } else {
                Vec::new()
            };
            let head = endpoint
                .take(&mut frame, limit)?
                .ok_or(io::ErrorKind::BrokenPipe)?;
            let reply = parse(head, frame, id)?;
            state = self.state.lock().unwrap();
            state.streams[stream].slot.as_mut().unwrap().endpoint = Some(endpoint);
            if state.pending.len() > 1 {
                self.changed.notify_all();
            }
            if state.closed {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if id == seq {
                state.pending.remove(&seq);
                return Ok(reply);
            }
            state.pending.insert(id, Pending::Ready(reply));
        }
    }
}

fn parse(head: [u8; 8], frame: Vec<u8>, seq: u32) -> io::Result<Option<Vec<u8>>> {
    if head[..4] != seq.to_le_bytes() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let n = u32::from_le_bytes(head[4..].try_into().unwrap());
    if n == REFUSED && frame.is_empty() {
        return Ok(None);
    }
    if n as usize != frame.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(frame))
}

#[cfg(test)]
#[path = "mail_tests.rs"]
mod tests;
