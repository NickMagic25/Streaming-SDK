# SDL 3 VideoToolbox benchmark

F downloads and uploads planar video. Z draws imported VideoToolbox pictures through SDL's Metal renderer. M uses PR #2's reference Metal shader with SDL 3. X decodes every frame and reuses the texture uploaded during warm-up. All four use HEVC hardware decoding, the same on-screen geometry, nearest filtering and the pacing fix.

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

The full run takes about nine minutes on an idle Mac. It uses five randomized blocks of eight runs each and measures eight seconds per run after three seconds of warm-up. The hold times are 3600 µs for 1440p120 and 5300 µs for 4K120. A repeat of the same command resumes at the first unfinished block and preserves interrupted attempts for inspection. Use a distinct `--results` path to start a new experiment.

Each attempt writes raw JSON, a player log, and an explicit validity record. Locked or sleeping displays, fallback, incompatible loaded media libraries and missing on-screen timestamp callbacks invalidate the attempt. An explicit zero timestamp delivered by Metal counts as a frame never shown.

## Analyze after review

```sh
/usr/bin/python3 -B benchmarks/macos-sdl3/scripts/analysis.py benchmarks/macos-sdl3/results
/usr/bin/python3 -B -m unittest discover -s benchmarks/macos-sdl3/scripts
```

Analysis prints pass or fail for each mode in each block and for the full experiment. The Z-to-M limits must pass together in at least four blocks for each mode. The median paired F-to-Z CPU saving at 4K120 must reach 0.10 cores. An invalid mode in a block counts as a failure for that block.
