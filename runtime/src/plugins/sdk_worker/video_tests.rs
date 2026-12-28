use super::*;

// Each request describes a role-specific operation. No surface or window is
// required, so the same test covers both renderers on either platform.
const CASES: &[(&str, &[u8], usize)] = &[
    ("core.grayscale", &[42], grayscale::TABLE_BYTES),
    ("core.sdl-render", &[renderer::GRAPH], renderer::GRAPH_BYTES),
    (
        "core.video-decoder",
        &[
            decoder::PLAN,
            decoder::DEVICE | decoder::SOFTWARE,
            decoder::AUTO,
        ],
        2,
    ),
    (
        "core.sdl-render",
        &[renderer::VULKAN_IMAGES, 1, 1, 1, 1, 1],
        1,
    ),
    (
        "core.dxgi-render",
        &[
            renderer::DXGI_MODE,
            1,
            1,
            1,
            1,
            1,
            1,
            1,
            116,
            0,
            0,
            0,
            120,
            0,
            0,
            0,
        ],
        3,
    ),
];

#[test]
fn video_workers_reject_unrelated_operations_and_short_buffers() -> Result<()> {
    for &(owner, request, size) in CASES {
        let mut plugin = Builtin::new(owner)?;
        assert_eq!(plugin.request(request, size)?.len(), size);
        assert!(plugin.request(request, size - 1).is_err());
        for &(other, input, _) in CASES {
            if other != owner {
                assert!(plugin.request(input, LIMIT).is_err());
            }
        }
    }
    Ok(())
}

fn check_reused_map(mut decoder: Builtin) -> Result<()> {
    // A failed conversion midway through the map must send nothing and
    // leave no bytes in the next request, even after a large request.
    let bad = decoder.request_with(4, |bytes| {
        bytes.extend_from_slice(&[decoder::PACKET, 0, 1]);
        Err("invalid packet flag".into())
    });
    assert!(bad.is_err());
    for packets in [decoder::MAX_PACKETS, 1, 0, 4] {
        let reply = decoder.request_with(4, |bytes| {
            bytes.extend([decoder::PACKET, 1, 0]);
            bytes.extend((packets as u32).to_le_bytes());
            bytes.extend(0u16.to_le_bytes());
            for _ in 0..packets {
                bytes.extend([1, 0, 0, 0, 2]);
            }
            Ok(())
        })?;
        assert_eq!(&*reply, &[3, 0, 0, 0]);
    }
    Ok(())
}

#[test]
fn native_packet_map_encoding() -> Result<()> {
    check_reused_map(Builtin::new("core.video-decoder")?)
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "requires SDK User worker isolation on the test machine"]
fn sdk_video_worker_matches_native() -> Result<()> {
    check_reused_map(Builtin::start_user("core.video-decoder")?)?;
    for &(owner, request, size) in CASES {
        let mut native = Builtin::new(owner)?;
        assert!(matches!(native.mode, Execution::Native(_)));
        let mut worker = Builtin::start_user(owner)?;
        assert_eq!(
            worker.request(request, size)?,
            native.request(request, size)?
        );
        let (_, wrong_role, _) = CASES.iter().rev().find(|(id, _, _)| *id != owner).unwrap();
        assert!(worker.request(wrong_role, LIMIT).is_err());
    }
    Ok(())
}
