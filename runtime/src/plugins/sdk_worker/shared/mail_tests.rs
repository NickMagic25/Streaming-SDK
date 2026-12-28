use super::super::super::VIDEO;
use super::*;
use std::{io::Write, os::windows::io::AsHandle, thread};

const BUDGET: Duration = Duration::from_secs(2);

fn connected() -> (Transport, Mailbox, Mailbox) {
    let (mut t, _, _) = Transport::pipes().unwrap();
    let [video, audio] = t.state.get_mut().unwrap().streams.each_mut().map(|stream| {
        let [mapping, request, reply] = objects().unwrap();
        let other = Mailbox::map(
            false,
            &mapping,
            reply.try_clone().unwrap(),
            request.try_clone().unwrap(),
        )
        .unwrap();
        stream.slot = Some(Slot {
            endpoint: Some(Mailbox::map(true, &mapping, request, reply).unwrap()),
            flight: None,
        });
        other
    });
    (t, video, audio)
}

fn receive(slot: &mut Mailbox) -> u32 {
    slot.wait(false, 2000).unwrap();
    u32::from_le_bytes(slot.take(&mut Vec::new(), 0).unwrap().unwrap())
}

fn reply(slot: &mut Mailbox, seq: u32, len: u32, data: &[u8]) {
    let mut bytes = seq.to_le_bytes().to_vec();
    bytes.extend(len.to_le_bytes());
    bytes.extend(data);
    slot.put(&bytes).unwrap();
    slot.signal().unwrap();
}

#[test]
fn upload_can_reenter_same_lane_and_collect_exact_reply() {
    let (t, mut video, _) = connected();
    thread::scope(|s| {
        s.spawn(|| {
            assert_eq!(receive(&mut video), 1);
            reply(&mut video, 1, 1, &[7]);
            assert_eq!(receive(&mut video), 2);
            reply(&mut video, 2, REFUSED, &[]);
        });
        let mut calls = 0;
        let mut upload = || {
            calls += 1;
            assert_eq!(
                t.call(2, VIDEO, 2u32.to_le_bytes().to_vec(), 0, BUDGET, None)
                    .unwrap(),
                None
            );
        };
        assert_eq!(
            t.call(
                1,
                VIDEO,
                1u32.to_le_bytes().to_vec(),
                1,
                BUDGET,
                Some(&mut upload)
            )
            .unwrap(),
            Some(vec![7])
        );
        assert_eq!(calls, 1);
    });
    drop(t);
    video.wait(false, 2000).unwrap();
    assert!(video.take::<4>(&mut Vec::new(), 0).unwrap().is_none());
}

#[test]
fn audio_and_large_replies_progress_during_video_wait() {
    let (t, mut video, mut audio) = connected();
    thread::scope(|s| {
        let run = |id: u32, lane, max| {
            t.call(id, lane, id.to_le_bytes().to_vec(), max, BUDGET, None)
                .unwrap()
                .unwrap()
        };
        let v = s.spawn(move || run(1, VIDEO, 0));
        assert_eq!(receive(&mut video), 1);
        let a = s.spawn(move || run(2, AUDIO, LIMIT));
        assert_eq!(receive(&mut audio), 2);
        let payload = vec![0x77; LIMIT];
        reply(&mut audio, 2, LIMIT as u32, &payload);
        assert_eq!(a.join().unwrap(), payload);
        reply(&mut video, 1, 0, &[]);
        assert!(v.join().unwrap().is_empty());
    });
}

#[test]
fn concurrent_calls_on_one_lane_cannot_overwrite_each_other() {
    let (t, mut video, _) = connected();
    thread::scope(|s| {
        for i in 0..8u32 {
            let transport = &t;
            s.spawn(move || {
                for j in 0..50 {
                    let id = 1 + 50 * i + j;
                    let bytes = id.to_le_bytes().to_vec();
                    assert_eq!(
                        transport
                            .call(id, VIDEO, bytes.clone(), 4, BUDGET, None)
                            .unwrap(),
                        Some(bytes)
                    );
                }
            });
        }
        for _ in 0..400 {
            let id = receive(&mut video);
            reply(&mut video, id, 4, &id.to_le_bytes());
        }
    });
}

#[test]
fn reject_malformed_or_oversized_frames_and_stalled_worker() {
    for (id, n, data) in [
        (2, 0, vec![]),
        (1, 0, vec![1]),
        (1, 2, vec![1, 2]),
        (1, REFUSED, vec![1]),
        (1, 1, vec![]),
    ] {
        let (t, mut video, _) = connected();
        thread::scope(|s| {
            s.spawn(|| {
                assert_eq!(receive(&mut video), 1);
                reply(&mut video, id, n, &data);
            });
            let error = t
                .call(1, VIDEO, 1u32.to_le_bytes().to_vec(), 1, BUDGET, None)
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        });
    }
    let (t, _video, _audio) = connected();
    let error = t
        .call(1, VIDEO, vec![1], 0, Duration::from_millis(20), None)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn unverified_peer_gets_no_handles_and_retains_pipe_transport() {
    let (mut t, mut input, _) = Transport::pipes().unwrap();
    let mut output = PipeWriter::from(input.as_handle().try_clone_to_owned().unwrap());
    let proof = input.as_handle().try_clone_to_owned().unwrap();
    let inherited = input.as_raw_handle();
    thread::scope(|s| {
        s.spawn(move || {
            output.write_all(&0u32.to_le_bytes()).unwrap();
            let mut handles = [1; OFFER_SIZE];
            input.read_exact(&mut handles).unwrap();
            assert_eq!(handles, [0; OFFER_SIZE]);
            output.write_all(&[0]).unwrap();
            let mut tag = [0];
            input.read_exact(&mut tag).unwrap();
            assert_eq!(tag, [5]);
            output.write_all(&1u64.to_le_bytes()).unwrap();
        });
        t.connect(inherited, proof).unwrap();
        assert_eq!(
            t.call(1, VIDEO, vec![5], 0, BUDGET, None).unwrap(),
            Some(vec![])
        );
    });
}

#[test]
#[ignore = "requires Windows SDK AppContainer startup"]
fn mismatched_pipe_proof_keeps_the_real_worker_on_pipes() {
    use super::super::super::{MAGIC, OPEN, lane};
    use vibeshine_sdk_sandbox::Sandbox;
    let (mut t, input, output) = Transport::pipes().unwrap();
    let inherited = input.as_raw_handle();
    // The real process ID and numeric input handle alone are insufficient.
    // The other endpoint belongs to this launch but is a different object.
    let wrong = output.as_handle().try_clone_to_owned().unwrap();
    let child = Sandbox::new("core.tsuki", include_bytes!(env!("TSUKI_CORE_IMAGE")))
        .spawn(input, output)
        .unwrap();
    t.connect(inherited, wrong).unwrap();
    assert!(
        t.state
            .lock()
            .unwrap()
            .streams
            .iter()
            .all(|s| s.slot.is_none())
    );
    let name = "core.launcher-ui";
    let mut request = Vec::new();
    for word in [1u32, 1, name.len() as u32, MAGIC.len() as u32] {
        request.extend(word.to_le_bytes());
    }
    request.extend([OPEN, lane(name)]);
    request.extend(name.as_bytes());
    let reply = t
        .call(1, lane(name), request, MAGIC.len(), BUDGET, None)
        .unwrap()
        .unwrap();
    assert_eq!(reply, MAGIC);
    child.confirm();
    drop(t);
}
