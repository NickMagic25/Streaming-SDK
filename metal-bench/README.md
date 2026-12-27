# macOS zero-copy benchmark

The code that produced the numbers in issue #1 and in [frame-pacing.md](frame-pacing.md). It is not meant to be merged. It is based on f968466 and adds a `bench-video` command to the standalone client, with the wake-up and hold options.

- `baseline/`: scripts for the CPU, power and frame-work comparison.
- `pacing/`: scripts for the on-screen frame-time comparison. `confirm.sh` has the final settings.

The scripts are copied from a scratch folder and expect its layout: `sdk/` (this checkout), `deps/` (moonlight-qt-deps v8), `clips/` (from `make_clips.py`) and `app/` (from `build.sh`) next to them, with all scripts in one directory. The clips and raw results are not included.
