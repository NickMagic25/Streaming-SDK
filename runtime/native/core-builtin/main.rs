//! One SDK User process per client session. Video and audio run on
//! independent ordered threads. No package code is loaded here.
#![deny(unsafe_op_in_unsafe_fn)]
extern crate opusic_sys;
#[allow(dead_code)]
mod dispatch;
mod wire;
use dispatch::{Handler, LIMIT, MAGIC, audio, handler};
#[cfg(unix)]
use std::sync::{Arc, Mutex, mpsc};
use std::{
    collections::HashMap,
    ffi::c_void,
    io::{self, Read, Write},
    ptr::NonNull,
    thread,
};
use wire::*;

type Request = unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut u8, usize) -> i32;
type Destroy = unsafe extern "C" fn(*mut c_void);
unsafe extern "C" {
    fn m7_vrr_session() -> *mut c_void;
    fn m7_vrr_destroy(p: *mut c_void);
    fn m7_vrr_request(p: *mut c_void, data: *const u8, len: usize, out: *mut u8, cap: usize)
    -> i32;
    #[cfg(windows)]
    fn m7_vrr_plan_repair(
        pacing: *mut c_void,
        repair: *mut c_void,
        data: *const u8,
        len: usize,
        out: *mut u8,
        cap: usize,
    ) -> i32;
    fn m7_fsr_session() -> *mut c_void;
    fn m7_fsr_destroy(p: *mut c_void);
    fn m7_fsr_request(p: *mut c_void, data: *const u8, len: usize, out: *mut u8, cap: usize)
    -> i32;
}

struct Policy(NonNull<c_void>, Request, Destroy);
impl Drop for Policy {
    fn drop(&mut self) {
        // SAFETY: the matching constructor returned this unique pointer.
        unsafe { (self.2)(self.0.as_ptr()) }
    }
}
enum Role {
    Pacing(Policy),
    Repair(Policy),
    Audio(audio::Sink),
    Stateless(Handler),
}
impl Role {
    fn open(name: &str) -> Option<Self> {
        // SAFETY: only statically linked constructors. State lives on one
        // lane until close, rejection or EOF.
        Some(match name {
            "core.vrr" => Self::Pacing(Policy(
                NonNull::new(unsafe { m7_vrr_session() })?,
                m7_vrr_request,
                m7_vrr_destroy,
            )),
            "core.video-repair.fsr3" => Self::Repair(Policy(
                NonNull::new(unsafe { m7_fsr_session() })?,
                m7_fsr_request,
                m7_fsr_destroy,
            )),
            "core.opus-sdl" | "core.stereo-worker" => Self::Audio(Default::default()),
            _ => Self::Stateless(handler(name)?),
        })
    }
    fn call(&mut self, data: &[u8], max: usize, frame: &mut Vec<u8>) -> Option<()> {
        match self {
            Self::Pacing(Policy(state, call, _)) | Self::Repair(Policy(state, call, _)) => {
                let offset = frame.len();
                frame.resize(offset + max, 0);
                // SAFETY: the matching C adapter checks both lengths before
                // copying into aligned records and never retains the buffers.
                let ok = unsafe {
                    call(
                        state.as_ptr(),
                        data.as_ptr(),
                        data.len(),
                        frame[offset..].as_mut_ptr(),
                        max,
                    )
                };
                return (ok == 1).then_some(());
            }
            Self::Audio(sink) => sink.append_reply(data, frame)?,
            Self::Stateless(callback) => frame.extend_from_slice(&callback(data)?),
        }
        Some(())
    }
}

#[derive(Default)]
struct Job {
    seq: u32,
    id: u32,
    op: u8,
    lane: u8,
    max: usize,
    data: Vec<u8>,
}
impl Job {
    fn read(&mut self, input: &mut impl Read) -> io::Result<()> {
        let mut h = [0; HEADER];
        input.read_exact(&mut h)?;
        let len = self.header(h)?;
        self.data.resize(len, 0);
        input.read_exact(&mut self.data)
    }

    fn header(&mut self, h: [u8; HEADER]) -> io::Result<usize> {
        let num = |i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
        let (len, max) = (num(8) as usize, num(12) as usize);
        if len > LIMIT || max > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.seq = num(0);
        self.id = num(4);
        self.op = h[16];
        self.lane = h[17];
        self.max = max;
        Ok(len)
    }
    fn execute(&self, roles: &mut HashMap<u32, Role>, frame: &mut Vec<u8>) -> Option<()> {
        match self.op {
            OPEN if roles.len() < MAX_CALLS && !roles.contains_key(&self.id) => {
                let name = std::str::from_utf8(&self.data).ok()?;
                if lane(name) != self.lane {
                    return None;
                }
                roles.insert(self.id, Role::open(name)?);
                frame.extend_from_slice(MAGIC);
                Some(())
            }
            CALL => roles.get_mut(&self.id)?.call(&self.data, self.max, frame),
            #[cfg(windows)]
            PLAN_REPAIR if self.lane == VIDEO => {
                let (id, data) = self.data.split_first_chunk::<4>()?;
                let repair = u32::from_le_bytes(*id);
                if repair == self.id {
                    return None;
                }
                let [Some(Role::Pacing(vrr)), Some(Role::Repair(fsr))] =
                    roles.get_disjoint_mut([&self.id, &repair])
                else {
                    return None;
                };
                let offset = frame.len();
                frame.resize(offset + self.max, 0);
                // SAFETY: these distinct, live sessions have the required
                // types and stay exclusively borrowed for the whole batch.
                let ok = unsafe {
                    m7_vrr_plan_repair(
                        vrr.0.as_ptr(),
                        fsr.0.as_ptr(),
                        data.as_ptr(),
                        data.len(),
                        frame[offset..].as_mut_ptr(),
                        self.max,
                    )
                };
                (ok == 1).then_some(())
            }
            CLOSE => {
                roles.remove(&self.id);
                Some(())
            }
            _ => None,
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn repair_batch_requires_distinct_open_video_policies() {
    let mut roles = HashMap::from([
        (1, Role::open("core.vrr").unwrap()),
        (2, Role::open("core.video-repair.fsr3").unwrap()),
        (3, Role::open("core.opus-sdl").unwrap()),
    ]);
    let mut job = Job {
        op: PLAN_REPAIR,
        id: 1,
        lane: VIDEO,
        max: 32,
        ..Job::default()
    };
    let mut frame = Vec::new();
    for (id, peer, lane) in [
        (1, 1u32, VIDEO),
        (2, 1, VIDEO),
        (1, 3, VIDEO),
        (1, 4, VIDEO),
        (1, 2, AUDIO),
        (1, 2, CONTROL),
    ] {
        job.id = id;
        job.lane = lane;
        job.data = peer.to_le_bytes().to_vec();
        assert!(job.execute(&mut roles, &mut frame).is_none());
        // Wrong sessions and lanes are rejected before the C dispatch.
        assert!(frame.is_empty());
    }
    job.lane = VIDEO;
    job.data.truncate(3);
    assert!(job.execute(&mut roles, &mut frame).is_none());
    assert!(frame.is_empty());
    job.data = 2u32.to_le_bytes().to_vec();
    // Even two matching sessions cannot accept an empty timing request.
    assert!(job.execute(&mut roles, &mut frame).is_none());
}

#[cfg(unix)]
type Output = Arc<Mutex<io::PipeWriter>>;

#[derive(Default)]
struct Lane {
    roles: HashMap<u32, Role>,
    frame: Vec<u8>,
}
impl Lane {
    fn reply(&mut self, job: &Job) -> &[u8] {
        // Build the entire frame before taking the output lock. Binary
        // newlines must never split a response into multiple flushes.
        self.frame.clear();
        self.frame.extend_from_slice(&job.seq.to_le_bytes());
        self.frame.extend_from_slice(&REFUSED.to_le_bytes());
        if job.execute(&mut self.roles, &mut self.frame).is_some()
            && self.frame.len() - 8 <= job.max
        {
            let n = (self.frame.len() - 8) as u32;
            self.frame[4..8].copy_from_slice(&n.to_le_bytes());
        } else {
            self.roles.remove(&job.id);
            self.frame.truncate(8);
        }
        &self.frame
    }

    #[cfg(unix)]
    fn respond(&mut self, job: &Job, output: &Output) -> io::Result<()> {
        let reply = self.reply(job);
        output.lock().unwrap().write_all(reply)
    }
}

#[cfg(unix)]
fn spawn(
    name: &str,
    output: Output,
) -> io::Result<(mpsc::SyncSender<Job>, thread::JoinHandle<io::Result<()>>)> {
    let (tx, rx) = mpsc::sync_channel::<Job>(MAX_CALLS);
    let join = thread::Builder::new().name(name.into()).spawn(move || {
        let mut lane = Lane::default();
        for job in rx {
            lane.respond(&job, &output)?;
        }
        Ok(())
    })?;
    Ok((tx, join))
}
fn serve(
    mut input: impl Read,
    mut handle: impl FnMut(&mut Job) -> io::Result<()>,
) -> io::Result<()> {
    let mut job = Job::default();
    loop {
        match job.read(&mut input) {
            Ok(()) => handle(&mut job)?,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
    }
}

#[cfg(windows)]
mod mailbox;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
fn main() -> io::Result<()> {
    windows::run()
}

#[cfg(unix)]
fn main() -> io::Result<()> {
    // Line-buffered stdout can split a binary reply and wake the host
    // repeatedly. Write each assembled reply directly to the pipe.
    let handle = std::os::fd::AsFd::as_fd(&io::stdout()).try_clone_to_owned()?;
    let output = Arc::new(Mutex::new(io::PipeWriter::from(handle)));
    let (audio, a) = spawn("core-audio", Arc::clone(&output))?;
    let (control, c) = spawn("core-control", Arc::clone(&output))?;
    let mut video = Lane::default();
    serve(io::stdin().lock(), |job| {
        let queue = match job.lane {
            VIDEO => return video.respond(job, &output),
            AUDIO => &audio,
            CONTROL => &control,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        queue
            .try_send(std::mem::take(job))
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    })?;
    drop(audio);
    drop(control);
    for join in [a, c] {
        join.join().map_err(|_| io::ErrorKind::BrokenPipe)??;
    }
    Ok(())
}
