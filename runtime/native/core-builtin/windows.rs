use super::*;
use mailbox::{Mailbox, OFFER_SIZE};
use std::os::windows::io::{AsHandle, FromRawHandle, OwnedHandle};

// The host offers up to six handles duplicated into this worker. No process
// handle, object name or global namespace is needed on this side.
fn attach(bytes: [u8; OFFER_SIZE]) -> io::Result<[Mailbox; 2]> {
    let handles = std::array::from_fn(|i| {
        let value = u64::from_le_bytes(bytes[i * 8..][..8].try_into().unwrap());
        // SAFETY: the dedicated SDK startup pipe is written only by the
        // trusted host. Each handle is transferred once and owned here.
        (value != 0).then(|| unsafe { OwnedHandle::from_raw_handle(value as usize as _) })
    });
    let [
        Some(video),
        Some(request),
        Some(reply),
        Some(audio),
        Some(play),
        Some(pcm),
    ] = handles
    else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    Ok([
        Mailbox::map(false, &video, reply, request)?,
        Mailbox::map(false, &audio, pcm, play)?,
    ])
}

fn serve_pipe(pipe: OwnedHandle, primary: u8) -> io::Result<()> {
    // Windows serializes synchronous operations even on duplicate handles.
    // The same thread must write each reply before reading the next request.
    let input = io::BufReader::new(io::PipeReader::from(pipe.try_clone()?));
    let mut output = io::PipeWriter::from(pipe);
    let mut lanes = Lanes::default();
    serve(input, |job| output.write_all(lanes.reply(primary, job)?))
}

#[derive(Default)]
struct Lanes {
    media: Lane,
    control: Lane,
}
impl Lanes {
    fn reply(&mut self, primary: u8, job: &Job) -> io::Result<&[u8]> {
        let lane = match job.lane {
            id if id == primary => &mut self.media,
            CONTROL if primary == VIDEO => &mut self.control,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        Ok(lane.reply(job))
    }
}

fn serve_mailbox(mut slot: Mailbox, primary: u8) -> io::Result<()> {
    let mut lanes = Lanes::default();
    let mut job = Job::default();
    let mut reply = false;
    loop {
        slot.wait(reply, u32::MAX)?;
        let Some(header) = slot.take(&mut job.data, LIMIT)? else {
            return Ok(());
        };
        if job.header(header)? != job.data.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        slot.put(lanes.reply(primary, &job)?)?;
        reply = true;
    }
}

pub(super) fn run() -> io::Result<()> {
    let audio = io::stdout().as_handle().try_clone_to_owned()?;
    let video = io::stdin().as_handle().try_clone_to_owned()?;
    let mut hello = io::PipeWriter::from(video.try_clone()?);
    hello.write_all(&std::process::id().to_le_bytes())?;
    let mut handles = [0; OFFER_SIZE];
    io::PipeReader::from(video.try_clone()?).read_exact(&mut handles)?;
    let slots = attach(handles).ok();
    hello.write_all(&[u8::from(slots.is_some())])?;
    let thread = thread::Builder::new().name("core-audio".into());
    let join = if let Some([v, a]) = slots {
        let join = thread.spawn(move || serve_mailbox(a, AUDIO))?;
        serve_mailbox(v, VIDEO)?;
        join
    } else {
        let join = thread.spawn(move || serve_pipe(audio, AUDIO))?;
        serve_pipe(video, VIDEO)?;
        join
    };
    join.join().map_err(|_| io::ErrorKind::BrokenPipe)?
}
