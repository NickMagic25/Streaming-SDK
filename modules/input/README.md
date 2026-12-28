# Tsuki playback input policy

The signed native module `client.input-policy` uses `client-input-policy/1`.
It controls per-device disconnect detection, stats chords, controller mouse
emulation, desktop shortcuts, button and wheel mapping, rumble, trigger motors
and local pulse and waveform shaping. The separate `client.input` release still supplies
keyboard data and the desktop and controller device providers. Existing map
signers cannot select playback code.

To build the bundled policy as a standalone library on Linux, run from
`sdk/modules` with the target's Rust toolchain.

```sh
rustc --edition=2024 --crate-type=cdylib -O input/provider.rs -o client.input-policy.so
python3 publish.py out/feed/client.input-policy /private/policy.pem client.input-policy.so client.input-policy client-input-policy/1 x86_64-unknown-linux-gnu 0.1.1
```

Use the exact target and bundled version shown by `tsuki modules list`.
Configure the new ID with a dedicated native publisher pin in the existing
[SDK module configuration](../README.md#install-a-single-update). Use
`tsuki modules update client.input-policy` and start a new player
process. Use `tsuki modules rollback client.input-policy` to revert.
On Linux and Windows the isolated player keeps the bundled policy and
uses worker-provided gamepad mappings. Signed keyboard map data remains
available. Executable updates require an explicit opt-out of core plugin
isolation in Diagnostics and a restart. In native mode the player holds one
immutable policy table across all input threads and keeps the bundled
implementation on verification or loader failure.

The [C header](input_policy.h) defines the public interface. Device ownership,
focus suppression, mailbox ordering, device stops and clipboard checks stay in
the runtime. Session shortcuts Q/E/F/S remain owned by the session. The policy processes
validated haptic PCM frames before routing to the app, package controller
or linked device. Silence stays silent. Device reports and attributes use
the existing controller ABI.

Run the Linux signed update test from `sdk/modules`. The final argument can be
omitted for a standalone SDK test. The probe checks signed native behavior and
the bundled policy used in isolation without opening a device.

```sh
cargo build --locked -p streaming-input --features updates --example input-policy
python3 -B input/test-policy.py target/debug/examples/input-policy /path/to/tsuki
```
