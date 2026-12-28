use super::*;

const MAPPINGS: &[(&str, &[u8], usize)] = &[
    ("core.sdl-desktop", &[1, 1, 0, 1], desktop::BYTES),
    ("core.sdl-gamepad", b"sdl-gamepad/1\x00\x03", 530),
    #[cfg(windows)]
    ("core.xinput", b"xinput/1\x0a", 1),
];

#[test]
fn input_mappings_are_role_specific_and_bounded() -> Result<()> {
    for &(owner, request, size) in MAPPINGS {
        let mut plugin = Builtin::new(owner)?;
        assert_eq!(plugin.request(request, size)?.len(), size);
        assert!(plugin.request(request, size - 1).is_err());
        for &(other, input, _) in MAPPINGS {
            if other != owner {
                assert!(plugin.request(input, LIMIT).is_err());
            }
        }
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "requires SDK User worker isolation on the test machine"]
fn sdk_input_worker_matches_native() -> Result<()> {
    for &(owner, input, size) in MAPPINGS {
        let mut native = Builtin::new(owner)?;
        assert!(matches!(native.mode, Execution::Native(_)));
        let mut worker = Builtin::start_user(owner)?;
        assert_eq!(worker.request(input, size)?, native.request(input, size)?);
        let (_, wrong_role, _) = MAPPINGS.iter().find(|(id, _, _)| *id != owner).unwrap();
        assert!(worker.request(wrong_role, LIMIT).is_err());
    }
    Ok(())
}
