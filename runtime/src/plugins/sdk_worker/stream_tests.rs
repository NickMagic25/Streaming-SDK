use super::*;
use crate::session::{HOST_MODULE, SESSION_MODULE, TRANSPORT_MODULE};

fn check_stream_roles(
    mut check: impl FnMut(&'static str, &[(&[u8], usize)]) -> Result<()>,
) -> Result<()> {
    check(
        HOST_MODULE.id,
        &[
            (&[host::ACTION, host::RUNNING, 1, 1, host::RESUME], 1),
            (&[host::SELECT, 0, 1, 0], 4),
        ],
    )?;
    let offer = session::Offer {
        eligible: 0b01011,
        pyro: false,
        pace: 0,
        bitrate: Some(12000),
        mapped: false,
        stereo: true,
    };
    check(SESSION_MODULE.id, &[(&offer.encode(), 7)])?;
    let plan = transport::Capabilities {
        sunshine: true,
        pyro: false,
        extensions: [true; 7],
        audio: true,
        mapped: false,
    };
    let media = transport::Media {
        profile: 0x1000,
        hdr: false,
        full_range: false,
        bitrate: 12000,
        channels: 2,
        encrypted_video: true,
        encrypted_audio: false,
    };
    check(
        TRANSPORT_MODULE.id,
        &[(&plan.encode(), 2), (&media.encode(), 13)],
    )
}

#[test]
fn stream_requests_match_registered_roles() -> Result<()> {
    check_stream_roles(|owner, exchanges| {
        let mut plugin = Builtin::new(owner)?;
        for &(input, size) in exchanges {
            assert_eq!(plugin.request(input, size)?.len(), size);
            assert!(plugin.request(input, size - 1).is_err());
        }
        assert!(plugin.request(&[255], LIMIT).is_err());
        Ok(())
    })
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "requires SDK User worker isolation on the test machine"]
fn sdk_stream_worker_matches_native() -> Result<()> {
    check_stream_roles(|owner, exchanges| {
        let mut native = Builtin::new(owner)?;
        assert!(matches!(native.mode, Execution::Native(_)));
        let mut worker = Builtin::start_user(owner)?;
        for &(input, size) in exchanges {
            assert_eq!(worker.request(input, size)?, native.request(input, size)?);
        }
        assert!(worker.request(&[255], LIMIT).is_err());
        let (input, size) = exchanges[0];
        assert!(worker.request(input, size).is_err());
        Ok(())
    })
}
