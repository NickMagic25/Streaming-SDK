"""Offline player scenarios. Each Scenario runs in a fresh consumer process."""
import json
import os
from pathlib import Path
import tempfile
from unittest.mock import patch


def run(Scenario):
    # Keep module selection and runtime storage private even on a developer machine.
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as root, patch.dict(os.environ):
        for key in ("STREAMING_MODULES", "STREAMING_MODULAR_CLIENT"):
            os.environ.pop(key, None)
        client(Scenario, Path(root))
        players(Scenario)


def clock_reading(raw):
    # common-c may return zero at the first read of its process epoch.
    value = json.loads(raw)
    return type(value) is int and 0 <= value < 2**64


def client(Scenario, root):
    data, bundled = root / "data", root / "providers"
    data.mkdir()
    bundled.mkdir()
    config = dict(id="org.example.testviewer", version="1.2.3",
                  private_data=str(data), bundled_plugins=str(bundled))
    s = Scenario("client", {"deferred": True})
    s.error("version", diagnostic=b"call initialize first")
    s.error("initialize", dict(config, name="Retry", usbip_env="INVALID=KEY"), code=2,
            diagnostic=b"invalid USB/IP environment variable name")
    s.call("initialize", dict(config, name="Peer test viewer"), None)
    s.call("worker", result=None)
    s.call("version", result="1.0.0")
    s.call("plugins.identity", result=config)

    # Use only the bundled offline collection and the pristine built-in page.
    collection, plugin = "tsuki:collection", "tsuki.shadow-lift"
    revision = "11fa1237af5919580baab9addb6a6b6c449351d6f7152351eca86749bb3cb9a2"

    def grayscale(state):
        return next(p for p in state["settings"]["pages"] if p["id"] == "core.grayscale")

    def pristine(raw):
        state = json.loads(raw)
        return (state["installed"] == [] and grayscale(state)["revision"] == revision
                and any(p["repo"] == collection and p["id"] == plugin
                        and p["installable"] for p in state["available"]))

    def installed(enabled):
        def check(raw):
            rows = json.loads(raw)["installed"]
            return len(rows) == 1 and rows[0]["id"] == plugin and rows[0]["enabled"] is enabled
        return check

    fingerprint = "35fd4662cf8668baeb904bcb4dc9ce4f9d2836fa150bec70e2d47a24586609b2"

    def protected(message):
        return b"built-in collection" in message

    def stale_page(message):
        return b"settings changed" in message

    s.call("plugins.state", result=pristine)
    s.call("plugins.preview_repository", collection,
           lambda raw: json.loads(raw)["fingerprint"] == fingerprint)
    s.error("plugins.trust_repository", [collection, fingerprint], 2, protected)
    s.error("plugins.remove_repository", collection, 2, protected)
    s.call("plugins.refresh_repository", collection, pristine)
    s.call("plugins.save_settings", ["core.grayscale", revision, {"strength": 40}],
           lambda raw: grayscale(json.loads(raw))["config"] == {"strength": 40})
    s.error("plugins.save_settings", ["core.grayscale", revision, {"strength": 80}], 2, stale_page)
    s.error("plugins.choose", ["video.decode", "core.video-decoder"], 2, stale_page)
    s.call("plugins.install", [collection, plugin], installed(False))
    s.error("plugins.update", plugin, 2, lambda msg: b"no newer version" in msg)
    s.call("plugins.set_enabled", [plugin, True], installed(True))
    s.call("plugins.uninstall", plugin, lambda raw: json.loads(raw)["installed"] == [])
    s.call("plugins.request", ["state"],
           lambda raw: grayscale(json.loads(raw)["state"])["config"] == {"strength": 40})
    s.call("discover", result={"service": "_nvstream._tcp.local."})
    s.call("browse", 0, [])
    s.call("frame_clock", result=clock_reading)
    s.call("capture_clock", 0, None)
    s.call("stopped", result=False)
    s.call("reset_stop", result=None)

    # No socket can be opened. Check the built-in parser before any server I/O.
    address = "192.0.2.1:0"
    invalid_endpoint = b"expected an explicit IPv4 endpoint and nonzero port"
    s.error("probe", address, 2, invalid_endpoint)
    s.error("require_idle", diagnostic=b"probe or library required")
    s.error("session_action", [5, True], diagnostic=b"probe or library required")
    s.error("catalog", address, 2, invalid_endpoint)
    stale = {"generation": 7, "id": "5"}
    for method in ("cover", "quit_app", "stream_app"):
        request = {"selection": stale} if method == "stream_app" else stale
        s.error(method, request, diagnostic=b"missing or stale catalog")

    s.error("mode", "8192x8192x60", diagnostic=lambda msg: b"allocation limit" in msg)
    s.call("mode", "1280x720x60", dict(width=1280, height=720, fps=60, pixels=921600))
    plan = dict(presentation="windowed,1,1", vrr=True)
    s.error("presentation", dict(plan, latency="--fixed-composition-control"),
            diagnostic=lambda msg: b"VRR off" in msg)
    s.call("presentation", dict(plan, latency="--ultra-low-latency"),
           dict(window="windowed", effective_window="borderless", vsync=True,
                pacing=True, latency=1))
    # Reject incompatible requests before the SDK opens transport or display devices.
    s.error("stream", dict(address=address, app="5", options=dict(stereo=True, channels=6)),
            2, lambda msg: b"choose one audio mode" in msg)
    s.call("fixture_options", dict(decoder="software", vaapi="auto"), None)
    s.error("play_fixture_bytes", b"\x00\x00\x00\x02\x09\xf0", 2,
            b"VA-API cannot be combined with a software decoder")
    s.call("fixture_options", dict(mode="1280x720x60", decoder="software"), None)
    s.error("play_fixture", str(root / "absent.h264au"), 2,
            lambda msg: b"os error 2" in msg)
    s.run(subset=True)


def players(Scenario):
    s = Scenario("players")
    s.call("redirection.allows_paste", "text ✓".encode(), True)
    s.call("redirection.allows_paste", b"before\0after", False)
    s.error("redirection.allows_paste", b"\xff", diagnostic=b"expected UTF-8 text")
    s.call("redirection.allows_paste", b"safe", True)

    s.call("hud.open", {"contract": "stats-layout/1", "scale_percent": 90,
                       "rows": ["stream_stats"]},
           {"source": "custom", "layout": [90, 6, 0, 0, 0, 0]})
    sample = dict(width=1280, height=720, fps=60, codec="H.264", policy="VRR",
                  latency="Submit estimate", stats=dict(duration_us=1000000, live=1,
                  received=60, rendered=58, received_mbps=9.5))
    s.error("hud.format", dict(sample, rows=["one\ntwo"]),
            diagnostic=b"expected a nonempty, single-line HUD row")

    def formatted(raw):
        hud = json.loads(raw)
        return (hud["source"] == "bundled" and hud["policy"] == "VRR"
                and hud["latency"] == "Submit estimate"
                and hud["rows"][1] == "Received video: 9.5 Mbps")

    s.call("hud.format", sample, formatted)
    s.call("hud.close", result=None)
    s.error("hud.format", sample, diagnostic=b"open HUD first")

    decoder = dict(id="client.decode", contract="ml-ffmpeg/1",
                   target="x86_64-unknown-linux-gnu", operation="decoder.updated",
                   request={"clock": None})
    denied = b"application denied player module operation"
    s.peer("players.authorize", decoder, False)
    s.error("decoder.updated", {}, 2, denied)
    s.peer("players.authorize", decoder, True)
    s.call("decoder.updated", {}, False)
    s.error("decoder.open", dict(width=1280, height=720, format=1),
            diagnostic=b"select an updated decoder first")
    s.call("decoder.close", result=None)
    s.call("decoder.clock", result=clock_reading)
    s.peer("players.authorize", dict(id="client.launcher-input", contract="launcher-input/1",
           target=decoder["target"], operation="launcher.open",
           request=dict(selected=True, bundled=None)), False)
    s.error("launcher.open", {}, 2, denied)
    s.error("launcher.poll", diagnostic=b"open launcher input first")
    s.call("launcher.close", result=None)
    s.run(subset=True)
