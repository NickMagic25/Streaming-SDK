//! Sign and select a foreign C converter without touching a live input device.
#![cfg(all(feature = "host", target_os = "linux"))]
use std::{fs, path::Path, process::Command};
use streaming_device_output::{POINTER, Pointer, Request};
use streaming_updates::{execute, selected};

fn check() {
    let request = Request::mouse(10, 20);
    let first = Pointer::selected().unwrap();
    let x = |p: &Pointer| p.convert(&request).unwrap().events()[0].value;
    assert_eq!(x(&first), 10);
    execute(&POINTER, "update").unwrap();
    let active = Pointer::selected().unwrap();
    assert_eq!(x(&active), 321);
    assert_eq!(x(&first), 10);
    // A forged slot action in a mouse report must never reach uinput.
    assert!(active.convert(&Request::mouse(0, 20)).is_err());
    assert_eq!(x(&active), 321);
    let installed = selected(&POINTER).unwrap().unwrap();
    execute(&POINTER, "rollback").unwrap();
    assert_eq!(x(&Pointer::selected().unwrap()), 10);
    assert_eq!(x(&active), 321);
    // Preserve the highest attempted version after rollback.
    assert!(execute(&POINTER, "update").is_err());
    assert_eq!(installed.version.to_string(), "1.2.3");
}

#[test]
fn signed_pointer_selection_is_pinned_until_the_helper_retires() {
    if std::env::var_os("SDK_POINTER_TEST_CHILD").is_some() {
        check();
        return;
    }
    let temp = std::env::temp_dir().join(format!("streaming-pointer-{}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let run = |exe: &str, args: &[&str]| {
        let out = Command::new(exe)
            .current_dir(&temp)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    fs::write(temp.join("converter.c"),r#"
#include "pointer_output.h"
int32_t streaming_pointer_output_v1(const StreamingPointerRequest *in, StreamingPointerResponse *out) {
    out->count = 2;
    out->events[0] = (StreamingPointerEvent){3, in->x ? 0 : 47, 321};
    out->events[1] = (StreamingPointerEvent){3, 1, in->y};
    return 0;
}
"#).unwrap();
    run(
        "cc",
        &[
            "-shared",
            "-fPIC",
            "-I",
            root.to_str().unwrap(),
            "converter.c",
            "-o",
            "converter.so",
        ],
    );
    run(
        "openssl",
        &["genpkey", "-algorithm", "Ed25519", "-out", "key"],
    );
    let public = run(
        "openssl",
        &["pkey", "-in", "key", "-pubout", "-outform", "DER"],
    );
    let key: String = public[public.len() - 32..]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    run(
        "python3",
        &[
            root.join("../publish.py").to_str().unwrap(),
            "feed",
            "key",
            "converter.so",
            POINTER.id,
            POINTER.contract,
            POINTER.target,
            "1.2.3",
        ],
    );
    let config = temp.join("sources.json");
    fs::write(
        &config,
        format!(
            r#"{{"host.pointer":{{"repository":{:?},"key":"{}"}}}}"#,
            temp.join("feed"),
            key
        ),
    )
    .unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .env("STREAMING_MODULES", config)
        .env("SDK_POINTER_TEST_CHILD", "1")
        .args([
            "--exact",
            "signed_pointer_selection_is_pinned_until_the_helper_retires",
        ])
        .output()
        .unwrap();
    fs::remove_dir_all(&temp).unwrap();
    assert!(
        child.status.success(),
        "{} {}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}
