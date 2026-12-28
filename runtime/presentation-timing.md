# Presentation diagnostics

Apps using the [client API](../abi/client.md#playback) can set a stats layout, write a JSON Lines feed, or do both. The built-in Linux SDL and PyroWave Vulkan presenters and Windows DXGI support these options. Custom renderers own their displays.

Build `streaming-abi` with the `client` feature. On the main thread, open `client` and call `catalog` for the paired host. Pass the returned generation and the selected app's opaque ID as `{"generation":1,"id":"123"}`, using the actual values from that catalog. The [Rust binding](../abi/bindings/rust/README.md) uses the same C API with either shared or [embedded symbols](README.md#embed-the-player).

```rust
use serde_json::{Value, json};
use streaming_sdk::{Endpoint, Result, catalog};

fn play(client: &mut Endpoint, selection: &Value) -> Result<()> {
    let request = json!({
        "selection": selection,
        "options": {
            "layout": {
                "contract": "stats-layout/1",
                "scale_percent": 115,
                "rows": ["frametime_graph", "cpu_submit_interval", "cpu_prepare", "stream_stats"]
            },
            "timing_file": "session.jsonl"
        }
    });
    client.call_json(catalog::METHOD_CLIENT_STREAM_APP, &request)
}
```

Use the same endpoint for `catalog` and `stream_app`. Choose a new output path for each recording. Supplying a layout makes stats visible at startup. Omit the layout and leave `stats` false to record with the overlay hidden. The same options are available as `--stats-layout=FILE` and `--timing-feed=NEW-FILE` with `stream` and `demo-video`.

## Layout

Choose one to five distinct entries. Text blocks follow the requested order. The frame graph sits above the text. The scale is 75–175 percent, clamped to the available surface. A file can contain up to 4 KiB.

To validate a layout before playback, pass its JSON bytes to [`timing.layout.parse` on the `viewer` endpoint](../abi/viewer.md#timing). The result contains six renderer bytes. Rust exposes this check as `streaming_sdk::presentation::timing_feed::StatsLayout::parse`. Keep the original JSON object for the playback request.

| Rows | Observations |
| --- | --- |
| `stream_stats`, `compact_vrr`, `capture_latency_estimate` | Default stream summary, pacing and capture estimates |
| `vrr_policy`, `capture_latency` | Policy detail and capture coverage |
| `frametime_graph` | On Linux, up to 64 accepted frames with planned, submitted and confirmed display intervals. Gaps indicate missing evidence. |
| `cpu_submit_interval`, `cpu_prepare` | Time between accepted submissions and CPU preparation time before the pacing wait |
| `independent_flip_interval`, `flip_minus_target` | Display intervals and signed deviations from scheduled targets |
| `buffer_busy_skips` | Windows composition buffer starvation, unavailable on Linux |

For a hosted viewer, `stream_stats` uses the remote client’s network report while it is fresh. This avoids presenting local loopback latency as the remote round trip. After three seconds without a report, the viewer returns to local network measurements. Decode and rendering times describe the viewer itself.

## Interpreting the VRR budget

The CLI accepts a fixed allowance in whole milliseconds from 1 to 50. For example, `--vrr=1,8ms,9950,120,500,1` enables VRR with an 8 ms allowance, a 99.50% target, 120 seconds of history, 500 µs tolerance and smoothing enabled. A bare number in the second field is still measured in thousandths of a source frame. The [pacing API](../client/include/pacing_provider.h) uses `M7_FIXED_BUFFER_TIME` for a fixed budget and receives the equivalent frame-relative value at the negotiated rate.

On timed Vulkan FIFO under Wayland, the controller limits the 95th percentile of estimated added delay over five seconds of matched originals. The compact HUD shows the median of those estimates. Individual holds can exceed the allowance. A higher allowance can therefore produce the same displayed median for a smooth stream.

## Feed

On `viewer`, call `timing.snapshot` with one JSON record at a time. Rust can deserialize the reply as [`streaming_sdk::presentation::timing_feed::TimingSnapshot`](../abi/bindings/rust/src/presentation/timing_types.rs) with the default `json` feature. Check for `presentation-timing/1` and preserve 64-bit counters. Compare only within one session and epoch. The writer creates a new file, drops snapshots under pressure and writes at most four per second up to 64 MiB.

On Linux, `presenter` reports `sdl-software`, `sdl-opengl` or `pyrowave-vulkan`. A Linux display interval needs consecutive accepted frames with hardware timestamps matched by ID. The error metric additionally needs a target. CPU submissions never stand in for missing display events. Timing quantiles cover at most 120 observations from the last two seconds, and display metrics expire without a recent match for 250 ms. Unavailable metrics are null. The Windows composition skip counter stays zero on Linux. Capture latency in the feed requires a clock-mapped capture timestamp. The HUD may also show labeled estimates.

Run the headless tests from the SDK root after building the standalone example.

```sh
cargo build --manifest-path examples/client/Cargo.toml --locked
python3 runtime/check-linux-timing.py examples/client/target/debug/standalone-client
```
