#!/usr/bin/env python3
"""Validate raw runs and apply the section 8 acceptance criteria."""
import argparse
import json
import math
import re
import statistics
from pathlib import Path

MODES = {"1440p120": (2560, 1440, 120, 3600), "4k120": (3840, 2160, 120, 5300)}
VARIANTS = ("F", "Z", "M", "X")
BLOCKS = 5
MAX_BLOCKS = BLOCKS + 2
FRAMES = 960
WARMUP = 360
LIMITS = {
    "render_mean_ms": 0.10,
    "cpu_ms_per_frame": 0.25,
    "screen_latency_median_ms": 0.25,
    "screen_gap_sd_ms": 0.08,
    "screen_gap_p99_ms": 0.5,
    "never_shown": 1,
}

MEDIA_NAME = re.compile(r"(?:lib(?:avcodec|avutil|avformat|avfilter|avdevice|swscale|swresample|"
                        r"opus|placebo|sdl|moltenvk|ssl|crypto)[\d_.-]*(?:dylib|so)?|sdl[23](?:\.framework)?)", re.I)
BASE_COLUMNS = (
    "release_late_ns", "backlog", "alloc_wall", "alloc_cpu", "memcpy_wall", "memcpy_cpu",
    "send_wall", "send_cpu", "receive_wall", "receive_cpu", "download_wall", "download_cpu",
    "export_wall", "export_cpu", "update_wall", "update_cpu", "draw_wall", "draw_cpu",
    "present_wall", "present_cpu", "frame_wall", "frame_cpu", "present_late_ns", "unit_bytes",
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_images(images, library_dir):
    prefix = Path(library_dir).resolve()
    require(isinstance(images, list), "missing dyld images")
    sdl3 = []
    for image in images:
        parts = Path(image).parts
        require(not any(re.match(r"(?:lib)?SDL2(?:[.\-_/]|$)", part, re.I) for part in parts),
                f"SDL 2 loaded: {image}")
        if re.match(r"(?:lib)?SDL3(?:[.-]|$)", Path(image).name, re.I):
            sdl3.append(image)
        if any(MEDIA_NAME.fullmatch(part) for part in parts):
            require(image.startswith(("/usr/lib/", "/System/")) or Path(image).resolve().parent == prefix,
                    f"media image outside pinned prefix: {image}")
    require(len(sdl3) == 1 and Path(sdl3[0]).resolve().parent == prefix,
            f"expected exactly one pinned SDL 3 image, found {sdl3}")


def validate_cadence(run, fps, shown):
    details = run["details"]
    frames = run["frames"]
    refresh = details["display"]["refresh"]
    # Between one and two nominal refresh opportunities per clip frame.
    # The lower edge allows a 120 Hz mode reported at a fractional rate.
    require(math.isfinite(refresh) and 0.995 * fps <= refresh <= 2 * fps,
            f"display refresh {refresh} Hz outside {0.995 * fps:g}–{2 * fps:g} Hz")
    missed = frames - len(shown)
    # Score at least 99% of the intended pictures so the shown subset represents the run.
    require(missed * 100 <= frames, f"{missed}/{frames} frames never shown; need at least 99% shown")
    # With 100 intervals, a 1% tail has at least one observed sample.
    require(len(shown) - 1 >= 100, f"only {len(shown) - 1} on-screen gap samples; need 100")
    # Last warm-up return to last scored return spans N clip periods.
    # Allow one clip period of return-time displacement at either endpoint.
    require(abs(run["elapsed_ns"] * fps - frames * 1_000_000_000) <= 2_000_000_000,
            f"scored elapsed time {run['elapsed_ns'] / 1e9:.6f} s outside two clip periods of {frames / fps:g} s")
    # Compare the displayed span to the original frame indices. Each endpoint
    # can shift by a refresh interval without changing the underlying cadence.
    first_index, first_stamp = shown[0]
    last_index, last_stamp = shown[-1]
    expected = (last_index - first_index) * 1_000_000_000 / fps
    require(abs(last_stamp - first_stamp - expected) <= 2_000_000_000 / refresh,
            "on-screen cadence outside two refresh periods of the clip span")


def validate(run, variant, mode, frames, warmup, library_dir, capture=False):
    width, height, fps, hold = MODES[mode]
    require(run["variant"] == variant and run["mode"] == [width, height, fps], "wrong variant or mode")
    require(run["profile"] == "hevc" and run["timers"] == 1, "wrong profile or timers")
    require(run["pacing"]["sched"] == 4 and run["pacing"]["precise"] is True
            and run["pacing"]["hold_us"] == hold and run["pacing"]["burn_us"] == 0, "wrong pacing")
    require(all(run[k] == frames for k in ("frames", "units", "decoded", "submitted")), "incomplete run")
    require(run["warmup_frames"] == warmup, "wrong warmup")
    require(run["leases"]["acquired"] == run["leases"]["released"], "decoder leases remain live")
    check_images(run["images"], library_dir)

    details = run["details"]
    require(details["renderer"] == "metal" and details["video_driver"] == "cocoa", "wrong renderer")
    require(details["sdl_version"] == 3_004_012, "expected SDL 3.4.12")
    require(details["fallbacks"] == 0 and details["hardware_frames"] == frames, "fallback")
    require(details["geometry_changes"] == details["hidden_frames"] == 0, "window hidden or changed size")
    flags = details["window_flags_start"] | details["window_flags_end"]
    require(not flags & (0x4 | 0x8 | 0x40), "window hidden, minimized or occluded")
    require(details["uploads"] == (frames if variant == "F" else 0), "unexpected upload count")
    require(details["drawables_acquired"] == frames and len(details["drawables"]) == frames,
            "expected one drawable per frame")
    require(details["drawables_missing_timestamps"] == 0, "missing on-screen timestamp callbacks")
    require(all(len(row) == 3 and row[0] > 0 and row[1] >= 0 and row[2] >= 0
                for row in details["drawables"]), "malformed drawable samples")
    shown = [(index, row[2]) for index, row in enumerate(details["drawables"]) if row[2]]
    displayed = [stamp for _, stamp in shown]
    # Explicit zero from a delivered callback is a never-shown frame.
    require(len(displayed) >= min(2, frames), "too few on-screen timestamps")
    require(all(b > a for a, b in zip(displayed, displayed[1:])), "on-screen timestamps out of order")
    require(details["first_due_ns"] > 0 and all(stamp >= acquired for acquired, _, stamp
            in details["drawables"] if stamp), "on-screen clock is inconsistent")

    direct = variant in ("Z", "M")
    columns = BASE_COLUMNS + (("import_wall", "import_cpu") if direct else ())
    require(run["columns"] == list(columns), "raw columns missing or out of order")
    require(len(run["rows"]) == frames and all(len(row) == len(columns) for row in run["rows"]),
            "missing raw frame rows")
    cpu_metrics(run)
    if direct:
        d = details["direct"]
        require(d["imports"] == d["draws"] == frames, "direct path missed frames")
        require(all(d[k] == 0 for k in ("no_pass", "import_failed", "cap_timeouts", "live_after_drain")),
                "direct path failure or owners live at exit")
        session = d["session"]
        require(all(session[k] == 0 for k in ("no_pass", "import_failed", "cap_timeouts")),
                "warmup fallback or direct path failure")
        require(session["owners_created"] == session["owners_destroyed"], "unbalanced direct owners")
        require(1 <= d["peak_live"] <= 4, "direct path outside four-picture lifetime bound")
        require(all(row[10:16] == [0] * 6 for row in run["rows"]), "direct path transferred CPU pixels")
    if not capture:
        validate_cadence(run, fps, shown)
        require(details["destination"][2:] == [2560, 1440], "expected 2560x1440 display area")


def cpu_metrics(run):
    a, b = run["usage_start"], run["usage_end"]
    n, d = run["timebase"]
    first, last = a["player"], b["player"]
    require(first["pid"] == last["pid"] and n > 0 and d > 0, "missing player CPU baseline")
    ticks = sum(last[key] - first[key] for key in ("user_ticks", "system_ticks"))
    elapsed = b["at_ns"] - a["at_ns"]
    require(ticks > 0 and elapsed > 0, "missing player CPU use or elapsed time")
    ns = ticks * n / d
    return ns / run["frames"] / 1e6, ns / elapsed


def metrics(run):
    cpu_per_frame, cores = cpu_metrics(run)
    details = run["details"]
    first_due = details["first_due_ns"]
    fps = run["mode"][2]
    warmup = run["warmup_frames"]
    base = warmup * 1_000_000_000 // fps
    shown = [(i, row[2]) for i, row in enumerate(details["drawables"]) if row[2]]
    gaps = sorted((b - a) / 1e6 for (_, a), (_, b) in zip(shown, shown[1:]))
    indexes = [run["columns"].index(name) for name in ("draw_wall", "present_wall")]
    if "import_wall" in run["columns"]:
        indexes.append(run["columns"].index("import_wall"))
    return {
        "render_mean_ms": statistics.fmean(sum(row[c] for c in indexes) for row in run["rows"]) / 1e6,
        "cpu_ms_per_frame": cpu_per_frame,
        "cores": cores,
        "screen_latency_median_ms": statistics.median(
            (t - first_due - ((warmup + i) * 1_000_000_000 // fps - base)) / 1e6 for i, t in shown),
        "screen_gap_sd_ms": statistics.pstdev(gaps),
        "screen_gap_p99_ms": gaps[min(len(gaps) - 1, int(0.99 * len(gaps)))],
        "never_shown": run["frames"] - len(shown),
        "refresh_hz": details["display"]["refresh"],
    }


def exceeds(value, limit):
    return value > limit and not math.isclose(value, limit, rel_tol=0, abs_tol=1e-12)


def compare(z, m):
    return {key: z[key] - m[key] for key, limit in LIMITS.items()
            if exceeds(z[key] - m[key], limit)}


def block_numbers(group):
    lines = []
    for variant in VARIANTS:
        run = group[variant]
        numbers = f"{variant} {run['refresh_hz']:g} Hz, never shown {run['never_shown']}"
        if variant in ("Z", "M"):
            numbers += (f", render mean {run['render_mean_ms']:.3f} ms,"
                        f" CPU {run['cpu_ms_per_frame']:.3f} ms/frame,"
                        f" latency median {run['screen_latency_median_ms']:.3f} ms,"
                        f" gap SD {run['screen_gap_sd_ms']:.3f} ms,"
                        f" gap p99 {run['screen_gap_p99_ms']:.3f} ms")
        else:
            numbers += f", CPU {run['cpu_ms_per_frame']:.3f} ms/frame"
        lines.append(f"  {numbers}, {run['cores']:.3f} cores")
    return lines


def zero_copy_loss(reason):
    """How an invalid Z run counts. Replacing its block must not erase it."""
    # The display or window was not usable, whatever the player did.
    if reason.startswith(("main display is asleep", "display is locked", "player user does not own",
                          "display geometry changed", "display refresh", "window hidden")):
        return None
    # Late or missing pictures may come from the Mac, so one is tolerated, as in a scored block.
    if "never shown" in reason or reason.startswith(("scored elapsed time", "on-screen cadence", "only ",
                                                       "missing on-screen timestamp")):
        return "miss"
    # A crash, fallback, leak, wrong output or missing file.
    return "failure"


def evaluate(blocks):
    passed = {mode: 0 for mode in MODES}
    invalid_counts = dict.fromkeys(VARIANTS, 0)
    lost = {mode: 0 for mode in MODES}
    broken = False
    scored = 0
    savings = []
    lines = []
    for index, runs in enumerate(blocks, 1):
        problems = []
        for mode in MODES:
            for variant in VARIANTS:
                run = runs.get((mode, variant), "missing run")
                if isinstance(run, str):
                    invalid_counts[variant] += 1
                    problems.append(f"{mode} {variant}: {run}")
                    loss = zero_copy_loss(run) if variant == "Z" else None
                    lost[mode] += loss is not None
                    broken |= loss == "failure"
        if problems:
            lines.append(f"Block {index} INVALID")
            lines.extend(f"  {problem}" for problem in problems)
            continue
        if scored == BLOCKS:
            continue
        scored += 1
        for mode in MODES:
            label = f"Block {index} {mode}"
            group = {v: runs[mode, v] for v in VARIANTS}
            z, m = group["Z"], group["M"]
            miss = compare(z, m)
            if mode == "4k120":
                savings.append(group["F"]["cores"] - z["cores"])
            if miss:
                detail = ", ".join(f"{key} +{delta:.6g} (limit {LIMITS[key]})"
                                   for key, delta in miss.items())
                latency_miss = miss.get("screen_latency_median_ms")
                vsync_ms = 1000 / z["refresh_hz"]
                if latency_miss is not None and abs(latency_miss - vsync_ms) <= 0.25:
                    detail += f"; latency difference is within 0.25 ms of one vsync ({vsync_ms:.3f} ms)"
                lines.append(f"{label} FAIL {detail}")
            else:
                passed[mode] += 1
                lines.append(f"{label} PASS")
            lines.extend(block_numbers(group))
    invalid = scored < BLOCKS
    lines.append(f"Fully valid blocks scored {scored}/{BLOCKS} from {len(blocks)} completed blocks")
    lines.append("Invalid runs per variant: " + ", ".join(f"{v} {n}" for v, n in invalid_counts.items()))
    for variant, count in invalid_counts.items():
        if count >= 2:
            lines.append(f"WARNING: {variant} had {count} invalid runs. Validity may depend on the variant. "
                         "Dropping these blocks could hide a problem with it.")
    if broken:
        lines.append("Z failed outright in an invalid run. No replacement block can make up for that.")
    # At least four of five passes means at most one miss, wherever it happened.
    enough = {mode: count - lost[mode] >= 4 for mode, count in passed.items()}
    for mode, count in passed.items():
        verdict = "INVALID" if invalid else ("PASS" if enough[mode] else "FAIL")
        note = f", {lost[mode]} more missed in invalid blocks" if lost[mode] else ""
        lines.append(f"{mode} {verdict} {count}/{BLOCKS}{note}")
    # Sanity uses the median paired 4K saving over all five valid blocks.
    sanity = False
    if invalid:
        lines.append("4k120 CPU sanity INVALID")
    else:
        saving = statistics.median(savings)
        sanity = not exceeds(0.10, saving)
        lines.append(f"4k120 CPU sanity {'PASS' if sanity else 'FAIL'} {saving:.3f} cores saved (minimum 0.10)")
    verdict = "FAIL" if broken else "INVALID" if invalid else ("PASS" if all(enough.values()) and sanity else "FAIL")
    lines.append(f"Overall {verdict}")
    return verdict, lines


def load_blocks(results):
    plan = json.loads((results / "plan.json").read_text())
    require(plan["kind"] == "full", "analysis requires a full-run directory")
    require((results / "pixels" / "pass.json").is_file(), "missing passing pixel preflight")
    for index in range(1, MAX_BLOCKS + 1):
        runs = {}
        block = results / f"block-{index}"
        if not (block / "done.json").is_file():
            break
        for mode in MODES:
            for variant in VARIANTS:
                try:
                    path = block / f"{mode}-{variant}"
                    status = json.loads(path.with_suffix(".status.json").read_text())
                    require(status["valid"] is True, status.get("reason", "invalid attempt"))
                    run = json.loads(path.with_suffix(".json").read_text())
                    validate(run, variant, mode, FRAMES, WARMUP, plan["library_dir"])
                    runs[mode, variant] = metrics(run)
                except (OSError, TypeError, KeyError, ValueError, IndexError) as error:
                    runs[mode, variant] = str(error)
        yield runs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    args = parser.parse_args()
    try:
        verdict, lines = evaluate(list(load_blocks(args.results)))
        print(*lines, sep="\n")
    except (OSError, KeyError, TypeError, ValueError) as error:
        print(f"Overall INVALID {error}")
        return 2
    return {"PASS": 0, "FAIL": 1, "INVALID": 2}[verdict]


if __name__ == "__main__":
    raise SystemExit(main())
