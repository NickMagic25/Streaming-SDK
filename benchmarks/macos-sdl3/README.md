# SDL 3 VideoToolbox benchmark

F downloads and uploads planar video. Z draws imported VideoToolbox pictures through SDL's Metal renderer. M rebuilds PR #2's shader-based drawing approach on SDL 3 in this benchmark player. X decodes every frame and reuses the texture uploaded during warm-up. All four use HEVC hardware decoding, the same on-screen geometry, nearest filtering and the pacing fix.

The measured result is in [RESULTS.md](RESULTS.md).

## Setup

On macOS, start from a checkout of this branch with Xcode command-line tools, CMake, pkg-config, FreeType development files and Python 3.9 or newer. Use either mise with Rust 1.100.1 and CMake 3.31.12 available or rustup with Rust 1.100.1 and CMake on the path.

```sh
benchmarks/macos-sdl3/scripts/setup.sh
```

Setup verifies the SHA-256 of the pinned moonlight-qt-deps macOS v8 archive and PR #2's clip archive. It builds the locked release with `bench-metal-direct` and puts the executable under `benchmarks/macos-sdl3/work/app/MacOS`. `BENCH_WORK` overrides the work directory. `BENCH_CACHE` points to a directory with the verified `deps.zip` and `clips.tar` downloads for reuse.

## Run

Leave the Mac idle with the main display awake and unlocked. Run the smoke test for validity or the full run for measurements.

```sh
/usr/bin/python3 -B benchmarks/macos-sdl3/scripts/run.py --smoke
/usr/bin/python3 -B benchmarks/macos-sdl3/scripts/run.py
```

When sharing a display with other test worktrees, pass the same `--display-lock` path to every runner. A lock is held only while a window is being tested. The runner compares RGB readbacks from M and Z first. Every channel must be within two codes. It keeps this readback out of timed runs.

The full run takes about nine minutes on an idle Mac. It scores five valid randomized blocks of eight runs each and measures eight seconds per run after three seconds of warm-up. Allow about two additional minutes if both replacement blocks are needed. The hold times are 3600 µs for 1440p120 and 5300 µs for 4K120. A repeat of the same command resumes at the first unfinished block and preserves interrupted attempts for inspection. Use a distinct `--results` path to start a new experiment.

The runner finishes an invalid block and keeps every file. After the five original blocks, it can run up to two replacement blocks, each with all variants in both modes and a newly randomized order saved with the plan. It stops as soon as five fully valid blocks have completed. Replacement is driven entirely by validity, so a valid block with a measured failure stays in the experiment.

Each attempt writes raw JSON when available, a player log, and a validity record. The validity record includes the 1-, 5- and 15-minute load averages at launch (or the initial sample if the player could not launch). The full runner retains the one-second idle CPU gate below 30% before every run and records its accepted CPU percentage. Locked or sleeping displays, fallback, incompatible loaded media libraries and missing on-screen timestamp callbacks invalidate the attempt. An explicit zero timestamp delivered by Metal counts as a frame never shown.

All four variants must meet these absolute validity checks before their run can be compared. The RGB readbacks are outside this timing protocol.

- At least 99% of scored pictures must be shown. This limits exclusion from the on-screen statistics to at most 1% of the intended pictures.
- At least 100 on-screen intervals are required to give the p99 tail at least one observed interval.
- Elapsed time from the final warm-up return to the final scored return must be within two clip periods of the nominal scored duration. This allows one period of return-time displacement at either endpoint.
- The first-to-last on-screen span, measured against the original frame indices, must be within two display refresh periods of the clip span. This allows one refresh of endpoint displacement on each end.
- Reported refresh must be finite and between 99.5% and 200% of the clip rate (119.4–240 Hz for 120 fps). This targets one to two refresh opportunities per clip frame and allows a fractional 120 Hz mode.

## Analyze after review

```sh
/usr/bin/python3 -B benchmarks/macos-sdl3/scripts/analysis.py benchmarks/macos-sdl3/results
/usr/bin/python3 -B -m unittest discover -s benchmarks/macos-sdl3/scripts
```

Matching the reference drawing path is the acceptance goal. For valid data, all six Z-to-M limits must pass together in at least four of five blocks for each mode. The median paired F-to-Z CPU saving at 4K120 must reach 0.10 cores.

Analysis reports refresh, absolute never-shown counts and the measured values for each compared block. A latency miss within 0.25 ms of one display refresh interval is annotated and still counts as a miss. Analysis scores the first five fully valid blocks in execution order. An invalid run excludes its entire block. The report names each invalid block, lists the affected modes and variants with reasons, and counts invalid runs per variant. Two or more invalid runs for a variant trigger a warning that excluding its blocks could hide a problem with it. An invalid zero-copy (Z) run still counts against Z: a crash, fallback, leak or wrong output makes the verdict FAIL, and a late or incomplete run is a miss for its mode, so a mode passes with at most one miss in total. Only a display that was locked, asleep or reconfigured, or a covered window, is not held against it. Otherwise the verdict is INVALID if fewer than five fully valid blocks are available. Analysis exits 0 for PASS, 1 for a measured FAIL, or 2 for INVALID.
