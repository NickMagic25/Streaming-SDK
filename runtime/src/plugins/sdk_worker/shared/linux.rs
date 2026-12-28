//! Use private stdio pipes with a nonblocking host end and blocking worker end.
use super::{Stream, remaining};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::{Errno, ioctl_fionbio},
};
use std::{
    io::{self, PipeReader, PipeWriter},
    os::fd::OwnedFd,
    time::Instant,
};

pub(super) struct Pipe(OwnedFd);

pub(super) const STREAMS: usize = 1;

pub(super) fn pipes() -> io::Result<([Stream; STREAMS], PipeReader, PipeWriter)> {
    let (requests, tx) = io::pipe()?;
    let (rx, responses) = io::pipe()?;
    ioctl_fionbio(&rx, true)?;
    ioctl_fionbio(&tx, true)?;
    Ok((
        [Stream::new(Pipe(rx.into()), Pipe(tx.into()))],
        requests,
        responses,
    ))
}

// Always try the nonblocking operation first. A partial transfer or signal
// must not restart the timeout, even for a large audio or graph reply.
fn transfer(
    fd: &OwnedFd,
    flags: PollFlags,
    until: Instant,
    mut attempt: impl FnMut() -> rustix::io::Result<usize>,
) -> io::Result<usize> {
    loop {
        let left = remaining(until)?;
        match attempt() {
            Ok(0) => return Err(io::ErrorKind::BrokenPipe.into()),
            Ok(n) => return Ok(n),
            Err(Errno::INTR) => continue,
            Err(Errno::AGAIN) => (),
            Err(e) => return Err(e.into()),
        }
        let timeout = Timespec::try_from(left).unwrap();
        match poll(&mut [PollFd::new(fd, flags)], Some(&timeout)) {
            Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
            Ok(_) | Err(Errno::INTR) => (),
            Err(e) => return Err(e.into()),
        }
    }
}

impl Pipe {
    pub(super) fn read(&mut self, buf: &mut [u8], until: Instant) -> io::Result<usize> {
        transfer(&self.0, PollFlags::IN, until, || {
            rustix::io::read(&self.0, &mut *buf)
        })
    }

    pub(super) fn write(&mut self, buf: &[u8], until: Instant) -> io::Result<usize> {
        transfer(&self.0, PollFlags::OUT, until, || {
            rustix::io::write(&self.0, buf)
        })
    }
}
