//! Hardware-free probe for the same table consumed by the player.
use streaming_input::policy::{self, Frame, MODULE};

fn main() -> streaming_updates::Result<()> {
    let action = std::env::args().nth(1).unwrap_or_default();
    match action.as_str() {
        "list" => streaming_updates::describe(&MODULE),
        "probe" | "probe-bundled" => {
            if action == "probe-bundled" && !policy::prepare_bundled() {
                return Err("native input policy is already active".into());
            }
            policy::prepare();
            let motion = policy::controller(Frame {
                held_ns: 800_000_000,
                buttons: 0x1000,
                mapped: 0x1000,
                lx: 7000,
                ly: -7000,
                enabled: 1,
                mouse: 0,
            });
            let rumble = policy::motors(1, 20, 40, 0);
            let local = policy::motors(5, 20, 40, 200);
            let stop = policy::motors(1, 0, 0, 0);
            let mut scratch = [0; 12];
            let waveform =
                policy::waveform(42, &[1, 0, 2, 0, 3, 0, 0, 0, 0, 0, 0, 0], &mut scratch);
            let result = serde_json::json!({
                "waveform": waveform,
                "disconnect": policy::disconnect(0x330),
                "motion": [motion.x, motion.y, i16::from(motion.mouse), i16::from(motion.left)],
                "shortcut": policy::shortcut(i32::from(b'z')),
                "button": policy::button(1, true),
                "wheel": policy::wheel(9, false),
                "rumble": [rumble.low, rumble.high],
                "duration_ms": local.duration_ms,
                "stop": [stop.low,stop.high],
            });
            println!("{result}");
        }
        _ => streaming_updates::command(&MODULE, &action)?,
    }
    Ok(())
}
