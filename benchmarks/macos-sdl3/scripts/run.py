#!/usr/bin/env python3
"""Run the locked SDL 3 benchmark. Resume by repeating the same command."""
import argparse
import contextlib
import ctypes
import hashlib
import json
import os
import plistlib
import random
import signal
import subprocess
import sys
import time
from pathlib import Path

from analysis import BLOCKS, FRAMES, MAX_BLOCKS, MODES, VARIANTS, WARMUP, require, validate

ROOT = Path(__file__).resolve().parents[1]
WORK = Path(os.environ.get("BENCH_WORK", ROOT / "work")).resolve()


class Stop(RuntimeError):
    pass


def write_json(path, value):
    staging = path.with_suffix(".tmp")
    staging.write_text(json.dumps(value, indent=2) + "\n")
    staging.replace(path)


def sha(path):
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


class DisplayBusy(Stop):
    pass


class Monitor:
    def __init__(self):
        self.cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
        self.cg.CGMainDisplayID.restype = ctypes.c_uint32
        self.cg.CGDisplayIsAsleep.argtypes = (ctypes.c_uint32,)
        self.cg.CGDisplayIsAsleep.restype = ctypes.c_uint32
        self.system = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
        self.system.mach_host_self.restype = ctypes.c_uint
        self.host = self.system.mach_host_self()

    def check_display(self):
        display = self.cg.CGMainDisplayID()
        if not display or self.cg.CGDisplayIsAsleep(display):
            raise Stop("main display is asleep or unavailable")
        root = plistlib.loads(subprocess.check_output(
            ["/usr/sbin/ioreg", "-n", "Root", "-d1", "-a"], timeout=3))
        if isinstance(root, list):
            root = root[0]
        users = root.get("IOConsoleUsers", [])
        console = next((u for u in users if u.get("kCGSSessionOnConsoleKey")), None)
        if not console or root.get("IOConsoleLocked") or console.get("CGSSessionScreenIsLocked"):
            raise Stop("display is locked or has no console session")
        if console.get("kCGSSessionUserIDKey") != os.getuid():
            raise Stop("player user does not own the console session")

    def cpu_ticks(self):
        info, count = (ctypes.c_uint * 4)(), ctypes.c_uint(4)
        if self.system.host_statistics(self.host, 3, info, ctypes.byref(count)) != 0:
            raise Stop("host_statistics failed")
        return list(info)

    def wait_idle(self):
        # Use PR #2's 30% whole-machine limit before opening each window.
        for _ in range(60):
            self.check_display()
            before = self.cpu_ticks()
            time.sleep(1)
            delta = [(b - a) & 0xffffffff for a, b in zip(before, self.cpu_ticks())]
            busy_ticks = delta[0] + delta[1] + delta[3]
            if 100 * busy_ticks < 30 * sum(delta):
                return 100 * busy_ticks / sum(delta)
        raise Stop("Mac stayed above the 30% CPU load limit for one minute")


@contextlib.contextmanager
def directory_lock(path, wait=0):
    deadline = time.monotonic() + wait
    while True:
        try:
            path.mkdir()
            break
        except FileExistsError as error:
            if time.monotonic() >= deadline:
                raise DisplayBusy(f"lock is already held: {path}") from error
            time.sleep(0.25)
    try:
        yield
    finally:
        path.rmdir()


def stop_child(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def player_run(args, monitor, plan, path, mode, variant, frames, warmup, *, pixels=False):
    width, height, fps, hold = MODES[mode]
    raw = path.with_suffix(".json")
    pixel = path.with_suffix(".rgb")
    cmd = [
        plan["player"], "bench-video", plan["clips"][mode]["path"],
        f"--variant={variant}", f"--mode={width}x{height}x{fps}", "--profile=hevc",
        f"--frames={frames}", f"--warmup-frames={warmup}", "--timers=on",
        "--sched=realtime", "--wait=precise", f"--hold-us={hold}",
        f"--out={raw}", "--window=borderless",
    ]
    if pixels:
        cmd.append(f"--capture-rgb={pixel}")
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("DYLD_", "SDL_", "MTL_", "METAL_", "STREAMING_"))}
    env.update(SDL_VIDEO_DRIVER="cocoa", SDL_RENDER_SCALE_QUALITY="nearest",
               XDG_CONFIG_HOME=str(args.results / "config"))
    status_file = path.with_suffix(".status.json")
    status = {"valid": False, "reason": "interrupted or still running", "command": cmd,
              "load_average": os.getloadavg()}
    write_json(status_file, status)
    if not args.smoke:
        try:
            status["idle_gate_busy_percent"] = monitor.wait_idle()
        except (Stop, subprocess.SubprocessError) as error:
            status.update(reason=str(error))
            write_json(status_file, status)
            raise
    returncode = None
    reason = ""
    try:
        with directory_lock(args.display_lock, wait=300):
            status["load_average"] = os.getloadavg()
            write_json(status_file, status)
            monitor.check_display()
            deadline = time.monotonic() + 30 + (frames + warmup) / fps
            with path.with_suffix(".log").open("w") as log:
                child = subprocess.Popen(cmd, env=env, stdout=log, stderr=subprocess.STDOUT)
                try:
                    while True:
                        try:
                            returncode = child.wait(timeout=0.5)
                            break
                        except subprocess.TimeoutExpired:
                            monitor.check_display()
                            if time.monotonic() > deadline:
                                raise Stop("player timed out")
                finally:
                    stop_child(child)
            monitor.check_display()
        log_text = path.with_suffix(".log").read_text(errors="replace")
        if returncode == 4 or "bench-video fallback " in log_text:
            reason = next((line for line in log_text.splitlines()
                           if "bench-video fallback " in line), "bench-video fallback")
        elif returncode:
            reason = f"player exited with {returncode}"
        else:
            report = json.loads(raw.read_text())
            validate(report, variant, mode, frames, warmup, plan["library_dir"], capture=pixels)
    except DisplayBusy as error:
        status.update(reason=str(error))
        write_json(status_file, status)
        raise
    except (Stop, subprocess.SubprocessError, OSError, ValueError, TypeError, KeyError, IndexError) as error:
        reason = str(error)
    status.update(valid=not reason, reason=reason, exit=returncode)
    write_json(status_file, status)
    print(f"{path.parent.name} {mode} {variant} " + (f"INVALID {reason}" if reason else "valid"), flush=True)
    return None if reason else report


def archive_incomplete(folder):
    if not folder.exists():
        folder.mkdir()
    elif any(folder.iterdir()):
        i = 1
        while folder.with_name(f"{folder.name}-interrupted-{i}").exists():
            i += 1
        folder.rename(folder.with_name(f"{folder.name}-interrupted-{i}"))
        folder.mkdir()


def pixel_preflight(args, monitor, plan):
    folder = args.results / "pixels"
    receipt = folder / "pass.json"
    if receipt.is_file():
        return True
    archive_incomplete(folder)
    distances = {}
    for mode in MODES:
        reports = {}
        for variant in ("M", "Z"):
            reports[variant] = player_run(
                args, monitor, plan, folder / f"{mode}-{variant}", mode, variant, 1, 4, pixels=True)
        if not all(reports.values()):
            return False
        a, b = (reports[v]["details"] for v in ("M", "Z"))
        if any(a[k] != b[k] for k in ("destination", "output_size", "display")):
            print(f"{mode} pixel preflight FAIL display geometry differs", flush=True)
            return False
        count = a["destination"][2] * a["destination"][3] * 3
        m, z = ((folder / f"{mode}-{v}.rgb").read_bytes() for v in ("M", "Z"))
        if len(m) != count or len(z) != count or max(m) == min(m) or max(z) == min(z):
            print(f"{mode} pixel preflight FAIL invalid RGB readback", flush=True)
            return False
        # Two codes per channel covers matrix and sampling rounding.
        peak = max(abs(x - y) for x, y in zip(m, z))
        distances[mode] = peak
        print(f"{mode} pixel preflight {'PASS' if peak <= 2 else 'FAIL'}", flush=True)
    if any(peak > 2 for peak in distances.values()):
        return False
    write_json(receipt, {"max_channel_delta": distances, "limit": 2})
    return True


def block_orders(seed, count):
    rng = random.Random(seed)
    orders = []
    for _ in range(count):
        jobs = [[mode, variant] for mode in MODES for variant in VARIANTS]
        rng.shuffle(jobs)
        orders.append(jobs)
    return orders


def make_plan(args):
    clips = {}
    manifest = json.loads((WORK / "clips/manifest.json").read_text())
    for mode in MODES:
        entry = next(c for c in manifest["clips"] if c["name"] == f"{mode}-8")
        path = WORK / entry["file"]
        digest = sha(path)
        require(digest == entry["sha256"], f"clip checksum mismatch: {path}")
        clips[mode] = {"path": str(path), "sha256": digest}
    return {
        "kind": "smoke" if args.smoke else "full",
        "frames": 240 if args.smoke else FRAMES, "warmup": 60 if args.smoke else WARMUP,
        "player": str(args.player), "player_sha256": sha(args.player),
        "library_dir": str(args.library_dir), "seed": args.seed,
        "orders": block_orders(args.seed, 1 if args.smoke else MAX_BLOCKS), "clips": clips,
    }


def check_block_display(folder, reports):
    # Comparisons require the same geometry and display for all valid runs of a mode.
    keys = ("destination", "output_size", "display")
    for mode in MODES:
        group = {variant: r["details"] for (m, variant), r in reports.items() if m == mode and r}
        first = next(iter(group.values()), None)
        if first and any(any(d[k] != first[k] for k in keys) for d in group.values()):
            for variant in group:
                path = folder / f"{mode}-{variant}.status.json"
                status = json.loads(path.read_text())
                status.update(valid=False, reason="display geometry changed between variants")
                write_json(path, status)


def execute(args):
    args.results.mkdir(parents=True, exist_ok=True)
    with directory_lock(args.results / "runner.lock"):
        path = args.results / "plan.json"
        plan = make_plan(args)
        if path.exists():
            require(json.loads(path.read_text()) == plan, "resume inputs differ from saved plan")
        else:
            write_json(path, plan)
        monitor = Monitor()
        pixels_ok = pixel_preflight(args, monitor, plan)
        if not pixels_ok and not args.smoke:
            raise Stop("pixel preflight failed")
        valid_needed = 1 if args.smoke else BLOCKS
        valid_blocks = 0
        for index, jobs in enumerate(plan["orders"], 1):
            folder = args.results / f"block-{index}"
            done = folder / "done.json"
            complete = done.exists()
            if complete:
                receipt = json.loads(done.read_text())
                require(receipt["order"] == jobs, f"block-{index} order differs from saved plan")
                print(f"block-{index} already complete", flush=True)
            else:
                archive_incomplete(folder)
                reports = {}
                for mode, variant in jobs:
                    reports[mode, variant] = player_run(
                        args, monitor, plan, folder / f"{mode}-{variant}", mode, variant,
                        plan["frames"], plan["warmup"])
                check_block_display(folder, reports)
            statuses = (json.loads((folder / f"{m}-{v}.status.json").read_text()) for m, v in jobs)
            valid = all(status["valid"] is True for status in statuses)
            if not complete:
                write_json(done, {"order": jobs, "valid": valid})
                print(f"block-{index} " + ("valid" if valid else "INVALID"), flush=True)
            valid_blocks += int(valid)
            if valid_blocks == valid_needed:
                return 0 if pixels_ok else 1
        print(f"INVALID {valid_blocks}/{valid_needed} fully valid blocks after {len(plan['orders'])} attempts",
              flush=True)
        return 1 if args.smoke else 2


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--player", type=Path, default=WORK / "app/MacOS/standalone-client")
    parser.add_argument("--library-dir", type=Path, default=WORK / "app/Frameworks")
    parser.add_argument("--results", type=Path)
    parser.add_argument("--display-lock", type=Path, default=WORK / "display.lock")
    parser.add_argument("--seed", type=int, default=7)
    parser.add_argument("--smoke", action="store_true", help="one block, only 240 scored frames per variant")
    args = parser.parse_args()
    args.player = args.player.resolve()
    args.library_dir = args.library_dir.resolve()
    args.results = (args.results or ROOT / ("smoke" if args.smoke else "results")).resolve()

    def interrupted(number, _):
        raise KeyboardInterrupt(f"signal {number}")

    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, interrupted)
    try:
        return execute(args)
    except (Stop, KeyboardInterrupt, OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"Stopped: {error}. Repeat the command to resume.", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
