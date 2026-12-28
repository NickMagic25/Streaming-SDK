//! Opt-in release benchmark. Measure only the synchronous policy calls,
//! excluding sandbox startup, pacing sleeps, device I/O and presentation.
use super::*;
use std::time::{Duration, Instant};

fn pair(owner: &'static str) -> Result<[Builtin; 2]> {
    let native = Builtin::new(owner)?;
    assert!(matches!(native.mode, Execution::Native(_)));
    Ok([native, Builtin::start_user(owner)?])
}

fn measure(
    mut pair: [Builtin; 2],
    payload: &[u8],
    expected: &[u8],
    hz: u32,
    calls: usize,
) -> Result<()> {
    let start = Instant::now();
    let groups = if hz == 0 { 3000 } else { 3 * hz };
    let mut samples = vec![[Vec::new(), Vec::new()]; calls];
    for i in 0..groups + 20 {
        if hz != 0 {
            let next = start + Duration::from_secs_f64(f64::from(i) / f64::from(hz));
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        // Alternate which mode goes first after a wakeup.
        for index in [i as usize % 2, 1 - i as usize % 2] {
            for sample in &mut samples {
                let t = Instant::now();
                let result = pair[index].request_with(expected.len(), |frame| {
                    frame.extend_from_slice(payload);
                    Ok(())
                })?;
                let elapsed = t.elapsed();
                assert_eq!(result.as_ref(), expected);
                if i >= 20 {
                    sample[index].push(elapsed);
                }
            }
        }
    }
    let rate = if hz == 0 {
        "continuous".to_owned()
    } else {
        format!("{hz} Hz")
    };
    for (position, modes) in samples.into_iter().enumerate() {
        for (name, mut times) in ["native", "SDK User"].into_iter().zip(modes) {
            times.sort_unstable();
            let p = |n: usize| times[(times.len() * n).div_ceil(100) - 1];
            eprintln!(
                "{} {name} ({groups} groups at {rate}, call {}/{calls}) p50 {:?}, p95 {:?}, p99 {:?}",
                pair[0].owner,
                position + 1,
                p(50),
                p(95),
                p(99)
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "release timing comparison requiring SDK User isolation"]
fn benchmark_core_handoffs() -> Result<()> {
    // Keep the worker and payload identical across the three calls. This
    // stateless request has no decoder state, devices or audio traffic.
    let packet = [decoder::PACKET, 0, 0, 0, 0, 0, 0, 0, 0];
    // An isolated query per frame keeps the preceding burst from
    // influencing the next idle wakeup.
    measure(pair("core.video-decoder")?, &packet, &[1, 0, 0, 0], 120, 1)?;
    for hz in [120, 0] {
        measure(pair("core.video-decoder")?, &packet, &[1, 0, 0, 0], hz, 3)?;
    }
    Ok(())
}

#[test]
#[ignore = "release timing comparison requiring SDK User isolation"]
fn benchmark_core_round_trips() -> Result<()> {
    let video = pair("core.video-decoder")?;
    let mut map = vec![decoder::PACKET, 0, 0];
    map.extend((128u32 * 1200).to_le_bytes());
    map.extend(2u16.to_le_bytes());
    for _ in 0..128 {
        map.extend(1200u32.to_le_bytes());
        map.push(0);
    }

    let mut audio = pair("core.opus-sdl")?;
    for decoder in &mut audio {
        let stereo = [b'F', 0x80, 0xbb, 0, 0, 240, 0, 240, 0, 1, 1, 0, 1];
        assert_eq!(decoder.request(&stereo, 1)?, [1]);
    }
    // A 5 ms stereo silence packet at 48 kHz. Both decoders must produce
    // exactly 240 frames of silence, including after the warm-up.
    let mut pcm = [0; 4 + 240 * 2 * 2];
    pcm[..4].copy_from_slice(&240i32.to_le_bytes());
    std::thread::scope(|scope| {
        let video = scope.spawn(|| measure(video, &map, &[1, 0, 0, 0], 120, 1));
        measure(audio, &[b'P', 0xec, 0xff, 0xfe], &pcm, 200, 1)?;
        video.join().unwrap()
    })
}
