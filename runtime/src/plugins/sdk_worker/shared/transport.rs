//! Direct worker calls share an in-flight limit and deadline. On Windows
//! a lane can switch to a shared mailbox during startup. Pipe callers
//! route replies by ID, including replies for other waiting callers.
use super::{AUDIO, MAX_CALLS, REFUSED};
use std::{
    collections::HashMap,
    io::{self, BufReader, PipeReader, PipeWriter, Read},
    sync::{Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

use platform::Pipe;
#[cfg(windows)]
#[path = "mail.rs"]
mod mail;

struct Reader {
    pipe: Pipe,
    until: Instant,
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.pipe.read(buf, self.until)
    }
}

fn remaining(until: Instant) -> io::Result<Duration> {
    until
        .checked_duration_since(Instant::now())
        .ok_or(io::ErrorKind::TimedOut.into())
}

enum Pending {
    Queued,
    Waiting { stream: usize, max: usize },
    Ready(Option<Vec<u8>>),
}
struct Stream {
    #[cfg(windows)]
    slot: Option<mail::Slot>,
    reader: Option<BufReader<Reader>>,
    writer: Option<Pipe>,
}
impl Stream {
    fn new(reader: Pipe, writer: Pipe) -> Self {
        Self {
            #[cfg(windows)]
            slot: None,
            reader: Some(BufReader::new(Reader {
                pipe: reader,
                until: Instant::now(),
            })),
            writer: Some(writer),
        }
    }
}

struct State {
    streams: [Stream; platform::STREAMS],
    pending: HashMap<u32, Pending>,
    closed: bool,
}

pub(super) struct Transport {
    state: Mutex<State>,
    changed: Condvar,
}

impl Transport {
    pub(super) fn pipes() -> io::Result<(Self, PipeReader, PipeWriter)> {
        let (streams, requests, responses) = platform::pipes()?;
        let transport = Self {
            state: Mutex::new(State {
                streams,
                pending: HashMap::new(),
                closed: false,
            }),
            changed: Condvar::new(),
        };
        Ok((transport, requests, responses))
    }

    pub(super) fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.pending.clear();
        self.changed.notify_all();
    }

    fn wait<'a>(
        &self,
        state: MutexGuard<'a, State>,
        until: Instant,
    ) -> io::Result<MutexGuard<'a, State>> {
        let (state, timeout) = self.changed.wait_timeout(state, remaining(until)?).unwrap();
        if timeout.timed_out() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(state)
    }

    fn read_reply(
        &self,
        reader: &mut BufReader<Reader>,
        stream: usize,
        caller: u32,
        limit: usize,
        sent: &mut Vec<u8>,
    ) -> io::Result<(u32, Option<Vec<u8>>)> {
        let mut head = [0; 8];
        reader.read_exact(&mut head)?;
        let seq = u32::from_le_bytes(head[..4].try_into().unwrap());
        let n = u32::from_le_bytes(head[4..].try_into().unwrap());
        // Check the original request's bound before allocating, even when
        // reading a reply for a different caller. Reject duplicates.
        // The reader always owns a still-waiting call. For its own reply
        // the bound is already known and the request storage is free.
        let max = if seq == caller {
            limit
        } else {
            let Some(&Pending::Waiting {
                stream: expected,
                max,
            }) = self.state.lock().unwrap().pending.get(&seq)
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            if stream != expected {
                return Err(io::ErrorKind::InvalidData.into());
            }
            max
        };
        if n == REFUSED {
            return Ok((seq, None));
        }
        if n as usize > max {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = if seq == caller {
            std::mem::take(sent)
        } else {
            Vec::new()
        };
        bytes.resize(n as usize, 0);
        reader.read_exact(&mut bytes)?;
        Ok((seq, Some(bytes)))
    }

    pub(super) fn call(
        &self,
        seq: u32,
        lane: u8,
        mut bytes: Vec<u8>,
        max: usize,
        budget: Duration,
        after_write: Option<&mut dyn FnMut()>,
    ) -> io::Result<Option<Vec<u8>>> {
        let until = Instant::now() + budget;
        // Windows dedicates its second duplex stream to audio. Both
        // streams share a single in-flight limit and retirement state.
        let stream = usize::from(platform::STREAMS == 2 && lane == AUDIO);
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if state.pending.len() >= MAX_CALLS {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        #[cfg(windows)]
        if state.streams[stream].slot.is_some() {
            return self.exchange(state, stream, seq, max, bytes, until, after_write);
        }
        // Bound queued writers too. Only accept replies once the caller
        // owns the writer. Never hold the state lock across pipe I/O.
        if state.streams[stream].writer.is_none() {
            state.pending.insert(seq, Pending::Queued);
            while state.streams[stream].writer.is_none() {
                state = self.wait(state, until)?;
                if state.closed {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
            }
        }
        let mut writer = state.streams[stream].writer.take().unwrap();
        state.pending.insert(seq, Pending::Waiting { stream, max });
        drop(state);
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            let n = writer.write(rest, until)?;
            rest = &rest[n..];
        }

        let mut state = self.state.lock().unwrap();
        state.streams[stream].writer = Some(writer);
        if state.pending.len() > 1 {
            self.changed.notify_all();
        }
        // The presenter can upload its original picture while the worker
        // calculates a deadline. Keep neither pipe nor the state lock here.
        // Other callers can still read and route this response by ID.
        if let Some(run) = after_write {
            drop(state);
            run();
            state = self.state.lock().unwrap();
        }
        loop {
            if state.closed {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if let Some(Pending::Ready(reply)) = state.pending.get_mut(&seq) {
                let reply = reply.take();
                state.pending.remove(&seq);
                return Ok(reply);
            }
            let Some(mut reader) = state.streams[stream].reader.take() else {
                state = self.wait(state, until)?;
                continue;
            };
            drop(state);
            reader.get_mut().until = until;
            let (id, reply) = self.read_reply(&mut reader, stream, seq, max, &mut bytes)?;
            state = self.state.lock().unwrap();
            state.streams[stream].reader = Some(reader);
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

#[cfg(test)]
mod tests {
    use super::super::VIDEO;
    use super::*;
    use std::{io::Write, thread};

    const BUDGET: Duration = Duration::from_secs(2);

    fn pipes() -> (Transport, PipeReader, PipeWriter) {
        let (t, input, output) = Transport::pipes().unwrap();
        #[cfg(windows)]
        let output = {
            use std::os::windows::io::AsHandle;
            drop(output);
            input.as_handle().try_clone_to_owned().unwrap().into()
        };
        (t, input, output)
    }

    fn header(output: &mut PipeWriter, seq: u32, size: u32) {
        output.write_all(&seq.to_le_bytes()).unwrap();
        output.write_all(&size.to_le_bytes()).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn audio_progresses_during_video_and_cannot_reply_for_it() {
        use std::os::windows::io::AsHandle;
        for wrong_stream in [false, true] {
            let (t, mut video_in, mut audio_out) = Transport::pipes().unwrap();
            let mut video_out =
                PipeWriter::from(video_in.as_handle().try_clone_to_owned().unwrap());
            let mut audio_in =
                PipeReader::from(audio_out.as_handle().try_clone_to_owned().unwrap());
            thread::scope(|scope| {
                let video = scope.spawn(|| t.call(1, VIDEO, vec![1], 0, BUDGET, None));
                let mut tag = [0];
                video_in.read_exact(&mut tag).unwrap();
                assert_eq!(tag, [1]);
                let audio = scope.spawn(|| t.call(2, AUDIO, vec![2], 0, BUDGET, None));
                audio_in.read_exact(&mut tag).unwrap();
                assert_eq!(tag, [2]);
                header(&mut audio_out, if wrong_stream { 1 } else { 2 }, 0);
                let result = audio.join().unwrap();
                if wrong_stream {
                    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
                } else {
                    assert_eq!(result.unwrap(), Some(vec![]));
                }
                header(&mut video_out, 1, 0);
                assert_eq!(video.join().unwrap().unwrap(), Some(vec![]));
            });
        }
    }

    #[test]
    fn work_after_write_does_not_hold_the_stream_or_consume_another_reply() {
        let (t, mut input, mut output) = pipes();
        let mut called = 0;
        thread::scope(|scope| {
            scope.spawn(|| {
                let mut tags = [0; 2];
                input.read_exact(&mut tags).unwrap();
                assert_eq!(tags, [1, 2]);
                header(&mut output, 1, 1);
                output.write_all(&[11]).unwrap();
                header(&mut output, 2, 1);
                output.write_all(&[22]).unwrap();
            });
            let mut work = || {
                called += 1;
                let reply = t.call(2, VIDEO, vec![2], 1, BUDGET, None).unwrap();
                assert_eq!(reply, Some(vec![22]));
            };
            let reply = t
                .call(1, VIDEO, vec![1], 1, BUDGET, Some(&mut work))
                .unwrap();
            assert_eq!(reply, Some(vec![11]));
        });
        assert_eq!(called, 1);
    }

    #[test]
    fn simultaneous_calls_route_reversed_and_fragmented_replies() {
        let (t, mut input, mut output) = pipes();
        thread::scope(|scope| {
            let first = scope.spawn(|| t.call(1, VIDEO, vec![1], 1, BUDGET, None).unwrap());
            let mut tag = [0];
            input.read_exact(&mut tag).unwrap();
            assert_eq!(tag, [1]);
            let second = scope.spawn(|| {
                t.call(2, VIDEO, vec![2; 131072], 131072, BUDGET, None)
                    .unwrap()
            });
            let mut block = vec![0; 131072];
            input.read_exact(&mut block).unwrap();
            assert!(block.iter().all(|&x| x == 2));
            header(&mut output, 2, block.len() as u32);
            for chunk in block.chunks(1023) {
                output.write_all(chunk).unwrap();
            }
            // A slower first request must not hold up delivery of the second.
            assert_eq!(second.join().unwrap().unwrap(), block);
            header(&mut output, 1, REFUSED);
            assert!(first.join().unwrap().is_none());
        });
        header(&mut output, 3, 0);
        assert_eq!(
            t.call(3, VIDEO, vec![3], 0, BUDGET, None).unwrap(),
            Some(vec![])
        );
    }

    #[test]
    fn unknown_duplicate_and_oversize_replies_fail_before_reading_payload() {
        for (id, size) in [(0, 0), (1, 0), (2, 33)] {
            let (t, _input, mut output) = pipes();
            header(&mut output, 1, 0);
            header(&mut output, id, size);
            t.call(1, VIDEO, vec![1], 0, BUDGET, None).unwrap();
            assert_eq!(
                t.call(2, VIDEO, vec![2], 32, BUDGET, None)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn stalled_read_and_full_request_pipe_time_out() {
        for blocked_write in [false, true] {
            let (t, _input, mut output) = pipes();
            let request = if blocked_write {
                vec![0; super::super::LIMIT]
            } else {
                header(&mut output, 1, 2);
                output.write_all(&[42]).unwrap();
                vec![1]
            };
            let result = t.call(1, VIDEO, request, 2, Duration::from_millis(30), None);
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
            t.close();
            assert_eq!(
                t.call(2, VIDEO, vec![2], 0, BUDGET, None)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::BrokenPipe
            );
        }
    }
}
