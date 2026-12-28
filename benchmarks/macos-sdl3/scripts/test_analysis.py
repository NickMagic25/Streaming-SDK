import contextlib
import copy
import io
import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import analysis as a
import run as runner


LIB = "/sdl3poc/pinned/lib"


def fixture(frames=960):
    columns = list(a.BASE_COLUMNS) + ["import_wall", "import_cpu"]
    row = [0] * len(columns)
    for name, ns in (("import_wall", 35_000), ("draw_wall", 75_000), ("present_wall", 90_000)):
        row[columns.index(name)] = ns
    drawables = [[101_000_000 + i * 1_000_000_000 // 120, 0, 104_000_000 + i * 1_000_000_000 // 120]
                 for i in range(frames)]
    elapsed = frames * 1_000_000_000 // 120
    return {
        "variant": "Z", "profile": "hevc", "mode": [2560, 1440, 120], "timers": 1,
        "pacing": {"sched": 4, "precise": True, "hold_us": 3600, "burn_us": 0},
        "frames": frames, "units": frames, "decoded": frames, "submitted": frames, "warmup_frames": 12,
        "elapsed_ns": elapsed,
        "leases": {"acquired": 16, "released": 16},
        "timebase": [2, 1],
        "usage_start": {"at_ns": 99_000_000, "player": {"pid": 42, "user_ticks": 1, "system_ticks": 5}},
        "usage_end": {"at_ns": 99_000_000 + elapsed, "player": {"pid": 42, "user_ticks": frames * 500_000 + 1, "system_ticks": 5}},
        "columns": columns, "rows": [list(row) for _ in range(frames)],
        "images": ["/sdl3poc/pinned/lib/libSDL3.dylib", "/sdl3poc/pinned/lib/libavcodec.62.dylib", "/usr/lib/libSystem.B.dylib", "/usr/lib/libcrypto.46.dylib"],
        "details": {
            "renderer": "metal", "video_driver": "cocoa", "sdl_version": 3_004_012, "fallbacks": 0,
            "hardware_frames": frames, "geometry_changes": 0, "hidden_frames": 0,
            "window_flags_start": 0x200, "window_flags_end": 0x200, "uploads": 0,
            "drawables_acquired": frames, "drawables_missing_timestamps": 0,
            "drawables": drawables, "display": {"refresh": 165.0},
            "first_due_ns": 100_000_000, "destination": [448, 398, 2560, 1440],
            "direct": {"imports": frames, "draws": frames, "no_pass": 0, "import_failed": 0, "cap_timeouts": 0,
                       "live_after_drain": 0, "peak_live": 4,
                       "session": {"no_pass": 0, "import_failed": 0, "cap_timeouts": 0,
                                   "owners_created": 16, "owners_destroyed": 16}},
        },
    }


class RawRuns(unittest.TestCase):
    def validate(self, run):
        a.validate(run, "Z", "1440p120", run["frames"], 12, LIB)

    def test_explicit_never_shown_counts_and_does_not_shift_latency_indices(self):
        run = fixture()
        run["details"]["drawables"][1][2] = 0
        self.validate(run)
        result = a.metrics(run)
        self.assertAlmostEqual(result["render_mean_ms"], 0.20)
        self.assertAlmostEqual(result["cores"], 0.12)
        self.assertAlmostEqual(result["cpu_ms_per_frame"], 1.0)
        self.assertAlmostEqual(result["screen_latency_median_ms"], 4.0)
        self.assertAlmostEqual(result["screen_gap_p99_ms"], 1000 / 120, places=5)
        self.assertEqual(result["never_shown"], 1)

    def test_bad_samples(self):
        mutations = (
            ("missing on-screen", lambda r: r["details"].update(drawables_missing_timestamps=1)),
            ("hidden", lambda r: r["details"].update(window_flags_end=0x4)),
            ("wrong renderer", lambda r: r["details"].update(renderer="software")),
            ("expected SDL", lambda r: r["details"].update(sdl_version=3_004_020)),
            ("fallback", lambda r: r["details"].update(fallbacks=1)),
            ("wrong pacing", lambda r: r["pacing"].update(hold_us=5300)),
            ("owners live", lambda r: r["details"]["direct"].update(live_after_drain=1)),
            ("SDL 2", lambda r: r["images"].append("/sdl3poc/pinned/lib/libSDL2-2.0.0.dylib")),
            ("outside pinned", lambda r: r["images"].append("/opt/homebrew/Cellar/ffmpeg/x/lib/libswscale.9.dylib")),
            ("incomplete run", lambda r: r.update(submitted=3)),
            ("too few on-screen", lambda r: [row.__setitem__(2, 0) for row in r["details"]["drawables"]]),
            ("transferred CPU pixels", lambda r: r["rows"][0].__setitem__(10, 1000)),
        )
        for message, mutate in mutations:
            with self.subTest(message=message):
                run = fixture()
                mutate(run)
                with self.assertRaisesRegex(ValueError, message):
                    self.validate(run)

    def test_coverage_limit_and_astra_sparse_run(self):
        run = fixture()
        for row in run["details"]["drawables"][1:10]:
            row[2] = 0
        self.validate(run)
        run["details"]["drawables"][10][2] = 0
        with self.assertRaisesRegex(ValueError, "10/960 frames never shown"):
            self.validate(run)
        for row in run["details"]["drawables"][1:-1]:
            row[2] = 0
        with self.assertRaisesRegex(ValueError, "958/960 frames never shown"):
            self.validate(run)

    def test_minimum_gap_samples(self):
        self.validate(fixture(101))
        with self.assertRaisesRegex(ValueError, "99 on-screen gap samples"):
            self.validate(fixture(100))

    def test_elapsed_time_must_match_frame_count(self):
        for displacement in (-3, -2, 2, 3):
            with self.subTest(displacement=displacement):
                run = fixture()
                run["elapsed_ns"] += int(displacement * 1_000_000_000 / 120)
                if abs(displacement) == 3:
                    with self.assertRaisesRegex(ValueError, "scored elapsed time"):
                        self.validate(run)
                else:
                    self.validate(run)

    def test_screen_span_compares_original_frame_indices(self):
        run = fixture()
        # Dropping an endpoint must not be mistaken for a slower display.
        run["details"]["drawables"][0][2] = 0
        self.validate(run)
        for factor in (0.5, 1.02):
            with self.subTest(factor=factor):
                run = fixture()
                for i, row in enumerate(run["details"]["drawables"]):
                    row[0] = 101_000_000 + int(i * factor * 1_000_000_000 / 120)
                    row[2] = row[0] + 3_000_000
                with self.assertRaisesRegex(ValueError, "on-screen cadence"):
                    self.validate(run)

    def test_plausible_refresh(self):
        for rate in (119.88, 120, 165, 240):
            run = fixture()
            run["details"]["display"]["refresh"] = rate
            self.validate(run)
        for rate in (0, 60, 241, float("nan"), float("inf")):
            with self.subTest(rate=rate):
                run = fixture()
                run["details"]["display"]["refresh"] = rate
                with self.assertRaisesRegex(ValueError, "display refresh"):
                    self.validate(run)


class SectionEight(unittest.TestCase):
    def blocks(self):
        sample = dict.fromkeys(a.LIMITS, 0.0)
        sample["cores"] = 0.2
        sample["refresh_hz"] = 165
        block = {(m, v): sample.copy() for m in a.MODES for v in a.VARIANTS}
        block["4k120", "F"]["cores"] = 0.3
        return [copy.deepcopy(block) for _ in range(a.BLOCKS)]

    def test_all_limits_inclusive_and_every_excess_fails(self):
        reference = dict.fromkeys(a.LIMITS, 1)
        boundary = {key: 1 + limit for key, limit in a.LIMITS.items()}
        self.assertEqual(a.compare(boundary, reference), {})
        for key in boundary:
            with self.subTest(key=key):
                excess = boundary.copy()
                excess[key] += 1 if key == "never_shown" else 0.00001
                self.assertEqual(set(a.compare(excess, reference)), {key})

    def test_one_failure_allowed_in_each_mode(self):
        blocks = self.blocks()
        blocks[0]["4k120", "Z"]["screen_gap_sd_ms"] = 0.09
        blocks[1]["1440p120", "Z"]["never_shown"] = 2
        passed, lines = a.evaluate(blocks)
        self.assertEqual(passed, "PASS")
        self.assertIn("1440p120 PASS 4/5", lines)
        self.assertIn("4k120 PASS 4/5", lines)

    def test_two_failures_in_either_mode_fail_overall(self):
        blocks = self.blocks()
        for block in blocks[:2]:
            block["1440p120", "Z"]["never_shown"] = 2
        self.assertEqual(a.evaluate(blocks)[0], "FAIL")

    def test_missing_block_fails_and_median_paired_cpu_sanity_is_required(self):
        self.assertEqual(a.evaluate(self.blocks()[:4])[0], "INVALID")
        blocks = self.blocks()
        for block in blocks[:3]:
            block["4k120", "F"]["cores"] = 0.299
        passed, lines = a.evaluate(blocks)
        self.assertEqual(passed, "FAIL")
        self.assertIn("4k120 CPU sanity FAIL", "\n".join(lines))

    def test_invalid_run_overrides_four_valid_passes(self):
        blocks = self.blocks()
        blocks[0]["1440p120", "X"] = "958/960 frames never shown"
        verdict, lines = a.evaluate(blocks)
        self.assertEqual(verdict, "INVALID")
        self.assertIn("Block 1 INVALID", lines)
        self.assertIn("  1440p120 X: 958/960 frames never shown", lines)
        self.assertIn("1440p120 INVALID 4/5", lines)
        self.assertIn("Overall INVALID", lines)

    def test_latency_miss_near_one_vsync_is_annotated_and_counted(self):
        blocks = self.blocks()
        blocks[0]["1440p120", "Z"]["screen_latency_median_ms"] = 1000 / 165
        verdict, lines = a.evaluate(blocks)
        self.assertEqual(verdict, "PASS")
        self.assertIn("1440p120 PASS 4/5", lines)
        self.assertIn("Block 1 1440p120 FAIL", lines[0])
        self.assertIn("one vsync", lines[0])
        self.assertIn("Z 165 Hz, never shown 0", "\n".join(lines))


class ReplacementDryRun(unittest.TestCase):
    def dry_run(self, invalid, measure_fail=()):
        """Drive the real runner and analysis CLI using synthetic player receipts."""
        def fake_player(_args, _monitor, _plan, path, mode, variant, frames, warmup):
            index = int(path.parent.name.split("-")[1])
            reason = invalid.get((index, mode, variant), "")
            runner.write_json(path.with_suffix(".status.json"), {
                "valid": not reason, "reason": reason, "load_average": [1.0, 2.0, 3.0],
            })
            if reason:
                path.with_suffix(".log").write_text(reason)
                return None
            sample = fixture(frames)
            w, h, fps, hold = a.MODES[mode]
            sample.update(mode=[w, h, fps], variant=variant, warmup_frames=warmup)
            sample["pacing"]["hold_us"] = hold
            sample["details"]["output_size"] = [3440, 1440]
            if variant in ("F", "X"):
                sample["columns"] = sample["columns"][:-2]
                sample["rows"] = [row[:-2] for row in sample["rows"]]
            if variant == "F":
                sample["details"]["uploads"] = frames
                sample["usage_end"]["player"]["user_ticks"] *= 3
            if (index, mode, variant) in measure_fail:
                for row in sample["rows"]:
                    row[sample["columns"].index("draw_wall")] += 1_000_000
            runner.write_json(path.with_suffix(".json"), sample)
            return sample

        with tempfile.TemporaryDirectory() as tmp:
            results = Path(tmp)
            plan = {"kind": "full", "frames": a.FRAMES, "warmup": a.WARMUP, "library_dir": LIB,
                    "orders": runner.block_orders(7, a.MAX_BLOCKS)}
            args = SimpleNamespace(results=results, smoke=False)
            (results / "pixels").mkdir()
            (results / "pixels/pass.json").write_text("{}")
            with patch.object(runner, "make_plan", return_value=plan), patch.object(runner, "Monitor"), \
                    patch.object(runner, "pixel_preflight", return_value=True), \
                    patch.object(runner, "player_run", side_effect=fake_player) as player, \
                    contextlib.redirect_stdout(io.StringIO()):
                runner_exit = runner.execute(args)
                calls = player.call_count
                self.assertEqual(runner.execute(args), runner_exit)
                self.assertEqual(player.call_count, calls, "resume repeated an already completed block")
            blocks = sorted(results.glob("block-*"))
            self.assertEqual(calls, len(blocks) * 8)
            for index, block in enumerate(blocks):
                done = json.loads((block / "done.json").read_text())
                self.assertEqual(len(list(block.glob("*.status.json"))), 8)
                self.assertEqual(done["order"], plan["orders"][index])
                self.assertEqual(len({tuple(job) for job in done["order"]}), 8)
            self.assertEqual(len({tuple(map(tuple, o)) for o in plan["orders"]}), a.MAX_BLOCKS)
            for (index, mode, variant), reason in invalid.items():
                self.assertEqual((results / f"block-{index}/{mode}-{variant}.log").read_text(), reason)
            with patch("sys.argv", ["analysis.py", str(results)]), contextlib.redirect_stdout(io.StringIO()) as out:
                analysis_exit = a.main()
            return runner_exit, analysis_exit, len(blocks), out.getvalue()

    def test_replacement_and_valid_failure(self):
        run, report, count, out = self.dry_run(
            {(1, "1440p120", "F"): "missing timestamps"},
            {(2, "4k120", "Z")},
        )
        self.assertEqual((run, report, count), (0, 0, 6))
        self.assertIn("Block 1 INVALID\n  1440p120 F: missing timestamps", out)
        self.assertNotIn("Block 1 4k120 PASS", out)
        self.assertIn("Block 2 4k120 FAIL", out)
        self.assertIn("4k120 PASS 4/5", out)
        self.assertIn("Block 6 4k120 PASS", out)

    def test_replacement_does_not_erase_a_zero_copy_failure(self):
        late = "10/960 frames never shown; need at least 99% shown"
        for reasons, expected in (
                (["player exited with 1"], 1),
                (["bench-video fallback metadata"], 1),
                (["decoder leases remain live"], 1),
                ([late], 0),  # one miss, as in a scored block
                ([late, late], 1),
                (["display is locked or has no console session"] * 2, 0)):
            with self.subTest(reasons):
                run, report, _, out = self.dry_run(
                    {(i, "4k120", "Z"): reason for i, reason in enumerate(reasons, 1)})
                self.assertEqual((run, report), (0, expected), out)

    def test_a_late_run_and_a_scored_failure_are_two_misses(self):
        _, report, _, out = self.dry_run(
            {(1, "4k120", "Z"): "on-screen cadence outside two refresh periods of the clip span"},
            {(2, "4k120", "Z")})
        self.assertEqual(report, 1, out)

    def test_valid_failures_do_not_trigger_replacement(self):
        run, report, count, out = self.dry_run({}, {(1, "4k120", "Z"), (2, "4k120", "Z")})
        self.assertEqual((run, report, count), (0, 1, 5))
        self.assertIn("Overall FAIL", out)

    def test_exhausted_budget_counts_variant_and_reports_invalid(self):
        run, report, count, out = self.dry_run({
            (1, "1440p120", "F"): "missing timestamps",
            (3, "4k120", "F"): "missing timestamps again",
            (6, "4k120", "X"): "playback fell back",
        })
        self.assertEqual((run, report, count), (2, 2, 7))
        self.assertIn("Fully valid blocks scored 4/5", out)
        self.assertIn("Invalid runs per variant: F 2, Z 0, M 0, X 1", out)
        self.assertIn("WARNING: F had 2 invalid runs. Validity may depend on the variant.", out)
        self.assertIn("Overall INVALID", out)

    def test_player_records_load_and_keeps_the_idle_gate(self):
        with tempfile.TemporaryDirectory() as tmp:
            results = Path(tmp)
            args = SimpleNamespace(results=results, smoke=False, display_lock=results / "display.lock")
            monitor = unittest.mock.Mock()
            monitor.wait_idle.return_value = 20.0
            plan = {"player": "unused", "clips": {"1440p120": {"path": "unused"}}, "library_dir": LIB}
            path = results / "1440p120-X"
            with patch.object(runner.os, "getloadavg", side_effect=[(3.0, 4.0, 5.0), (6.0, 7.0, 8.0)]), \
                    patch.object(runner.subprocess, "Popen", side_effect=OSError("synthetic launch failure")), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertIsNone(runner.player_run(args, monitor, plan, path, "1440p120", "X", 960, 360))
            monitor.wait_idle.assert_called_once()
            status = json.loads(path.with_suffix(".status.json").read_text())
            self.assertEqual(status["load_average"], [6.0, 7.0, 8.0])
            self.assertEqual(status["idle_gate_busy_percent"], 20.0)
            self.assertEqual(status["reason"], "synthetic launch failure")


if __name__ == "__main__":
    unittest.main()
