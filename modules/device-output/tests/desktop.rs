// Exercise the actual loader on Linux with a signed no-op C backend.
// No input is injected into the workstation.
#![cfg(all(feature = "host", target_os = "linux"))]

use std::{env, path::Path, process::Command};
use streaming_device_output::{
    DESKTOP,
    desktop::{Desktop, Event},
};
use streaming_updates::execute;

#[test]
fn signed_desktop_backend_is_held_until_last_release() {
    const FLAG: &str = "STREAMING_TEST_DESKTOP_CHILD";
    if env::var_os(FLAG).is_some() {
        assert_eq!(size_of::<Event>(), 12);
        let baseline = Desktop::selected().unwrap();
        let key = Event::key(65, true);
        assert!(baseline.send(key).is_err());
        execute(&DESKTOP, "update").unwrap();
        let active = Desktop::selected().unwrap();
        assert!(baseline.send(key).is_err());
        active.send(key).unwrap();
        active.send(Event::button(5, true)).unwrap();
        active.send(Event::motion(-12, 34)).unwrap();
        active.send(Event::wheel(-120, 120)).unwrap();
        // One of two requested wheel events accepted is an operation failure.
        assert!(active.send(Event::wheel(120, 120)).is_err());
        assert!(active.send(Event::key(66, true)).is_err());
        assert_eq!(
            active.send(Event::button(6, true)).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        execute(&DESKTOP, "rollback").unwrap();
        assert!(Desktop::selected().unwrap().send(key).is_err());
        active.send(Event::key(65, false)).unwrap();
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let status = Command::new("python3")
        .arg("-B")
        .arg(root.join("tests/desktop.py"))
        .arg(env::current_exe().unwrap())
        .arg(DESKTOP.id)
        .arg(DESKTOP.contract)
        .arg(DESKTOP.target)
        .env(FLAG, "1")
        .status()
        .unwrap();
    assert!(status.success());
}
