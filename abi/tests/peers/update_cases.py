"""Local signed releases and application-owned channel registrations."""
from hashlib import sha256
import json
import os
from pathlib import Path
from struct import pack
from tempfile import TemporaryDirectory


# Fixed signatures for the two fixture payloads. No signing key or network
# service is needed by the consumer suite.
KEY = "d9209ec614a8ccfa18dcc4628c2daa473f69a2cafcbcb6bfcf43ac6412317ae8"
SIGNED = {
    "host.ui": ("5aec85c8682e37e18894bdebffca91745d08b196e02b2936c4bcd042ed18253a"
                "be9d9e8eb2e658e5ff61ff95b9357ab72a79086059289c6e6b22ed8d849bdb0b"),
    "demo": ("dba42c983c1ee3a858afc677170449b9f5fa164b6d62d003fe10bea784337872"
             "585d3ee32e908228810ddb4c738f44e8b38843ed3bbb6f1dd26bdf76b7450700"),
}
TARGET = "x86_64-unknown-linux-gnu"
WEB = dict(id="host.ui", contract="web-console/1", target="any", bundled="0.1.0", limit=32 << 20)
SEAT = dict(id="host.multiuser", contract="managed-seat/1", target=TARGET,
            bundled="0.1.0", limit=64 << 20)
DEMO = dict(id="demo", contract="demo/1", target=TARGET, bundled="1.0.0", limit=1024)
LIBRARY = b"\x7fELF\x00\xff"
BUNDLE = b"PKG\n" + LIBRARY


def signed(module, data):
    fields = {k: module[k] for k in ("id", "contract", "target")}
    fields.update(version="1.1.0", size=len(data), sha256=sha256(data).hexdigest())
    return dict(manifest=json.dumps(fields, separators=(",", ":")), signature=SIGNED[module["id"]])


def web_package():
    def asset(name, data):
        return pack("<HI", len(name), len(data)) + name + data

    return (b"WEB01\n" + asset(b"index.html", b'<script src="/app.js"></script>')
            + asset(b"app.js", b"start()") + asset(b"icon.bin", b"\0\xff\x80"))


def seat_package():
    # Header-only test members. No executable is staged or launched.
    exe = bytearray(112)
    exe[:2] = b"MZ"
    exe[60] = 64
    exe[64:70] = b"PE\0\0\x64\x86"
    exe[88:90] = b"\x0b\x02"
    addon = exe.copy()
    addon[87] = 0x20
    entries = [b"fixture", b"controller", b"child", b"worker", exe, addon, bytes([4, 5, 6, 80, 93, 15])]
    return b"SEAT01\n" + b"".join(pack("<I", len(entry)) + entry for entry in entries)


def console(Scenario):
    s = Scenario("console")
    s.call("inventory", result=[WEB, SEAT])
    for method, data in [("web.validate", web_package()), ("seat.validate", seat_package())]:
        s.error(method, data[:-1])
        s.call(method, data, None)
    s.call("web.selected", result=False)
    s.error("@share.assets", code=2, diagnostic=b"no updated web console selected")
    s.error("web.get", "index.html", code=2, diagnostic=b"no updated web console selected")
    s.call("seat.selected", result=None)
    s.call("seat.worker_for_helper",
           result=lambda raw: Path(json.loads(raw)).is_absolute()
           and Path(json.loads(raw)).name == "vibeshine-core.exe")
    s.call("seat.pacing.bundled", result=dict(overload_samples=2, contention_samples=3,
                                             recovery_samples=3, overload_floor=0.65,
                                             contention_floor=0.85, recovery_multiplier=1.025))
    s.call("seat.pacing.decode", bytes([4, 5, 6, 80, 93, 15]),
           dict(overload_samples=4, contention_samples=5, recovery_samples=6,
                overload_floor=0.8, contention_floor=0.93, recovery_multiplier=1.015))
    # No machine pin is installed. Neither host approval nor an arbitrary
    # process-local feed can substitute for the machine's configuration.
    missing = b"seat updates require the machine module configuration"
    s.error("seat.updater_module", "status", code=2, diagnostic=missing)
    for method in ("seat.command", "seat.execute"):
        request = dict(method=method, action="status", module=SEAT)
        s.peer("console.authorize", request, False)
        s.error(method, "status", code=2, diagnostic=b"host did not authorize package update")
        s.peer("console.authorize", request, True)
        s.error(method, "status", code=2,
                diagnostic=missing if method == "seat.execute" else b"managed seat status failed")
    s.run(subset=True)


def registrations(Scenario, root):
    channels = dict(repository="Test/Package",
                    keys={"pre-release": "a" * 64, "stable": KEY},
                    modules=[dict(id="demo", contract="demo/1", targets=[TARGET])])
    s = Scenario("updates", dict(modules=[dict(DEMO, validate="peer")]))
    s.call("target", result=TARGET)
    s.call("sources_enabled", result=False)
    request = dict(path=str(root / "channels.json"), channels=channels)
    s.call("register_channels", request, True)
    s.error("register_channels", request, code=2,
            diagnostic=b"invalid or already registered release channels")
    s.call("sources_enabled", result=True)
    s.call("configured", "demo", True)
    record = dict(id="demo", contract="demo/1", target=TARGET, bundled="1.0.0",
                  configured=True, selected="1.0.0", can_rollback=False,
                  available=None, error=None, changed=False)
    s.call("run", dict(app="host", action="status"),
           dict(channel="stable", mode="off", last_check=None, next_check=None, modules=[record]))
    s.run(subset=True)

    # Each Scenario runs a fresh process with its own immutable channel pins.
    s = Scenario("updates")
    s.call("register_client", dict(id="viewer", private_data=str(root), channels=channels), True)
    s.call("sources_enabled", result=True)
    s.run(subset=True)
    assert (root / "viewer/plugins").is_dir()


def releases(Scenario, root):
    pins = root / "pins.json"
    pins.write_text(json.dumps({name: dict(repository=str(root), key=KEY, native=name == "demo")
                                for name in SIGNED}))
    os.environ["STREAMING_MODULES"] = str(pins)
    store = root / "pins.installed"
    web = store / "host.ui/any"
    web.mkdir(parents=True)
    data = web_package()
    (web / (sha256(data).hexdigest() + ".json")).write_bytes(data)
    (web / "state.json").write_text(json.dumps(dict(current=signed(WEB, data), highest="1.1.0")))
    s = Scenario("console")
    s.call("web.selected", result=True)
    s.call("@share.assets")
    s.call("web.get", "icon.bin", b"\0\xff\x80")
    s.call("web.get", "absent", b"")
    s.call("web.get", "app.js", b"start()")
    s.run(subset=True)

    digest = sha256(BUNDLE).hexdigest()
    (root / "latest.json").write_text(json.dumps(signed(DEMO, BUNDLE)))
    (root / digest).write_bytes(BUNDLE)
    component = dict(id="local", contract="local/1", file="local.so", bundled="1.0.0",
                     digest=sha256(LIBRARY).hexdigest())
    (root / "components.json").write_text(json.dumps([component]))
    (root / "bundled").mkdir()
    (root / "active").mkdir()
    (root / "bundled/local.so").write_bytes(LIBRARY)
    s = Scenario("updates", dict(package_root=str(root), modules=[dict(DEMO, validate="peer")]))
    s.call("inventory", result=[dict(id="local", contract="local/1", target=TARGET,
                                     bundled="1.0.0", limit=256 << 20), DEMO])
    s.call("configured", "local", False)
    s.call("prepare", "local", None)
    s.call("library_format", LIBRARY, None)
    update = dict(id="demo", action="update")
    s.peer("updates.validate.demo", BUNDLE, False)
    s.error("execute", update, code=2, diagnostic=b"core module operation failed")
    s.call("selected", "demo", None)
    s.peer("updates.validate.demo", BUNDLE, True)
    s.call("execute", update, dict(id="demo", version="1.1.0", status="selected"))
    folder = store / "demo" / TARGET
    member = folder / ("member-" + sha256(LIBRARY).hexdigest() + ".so")
    for method, payload, path in [("selected", BUNDLE, folder / (digest + ".so")),
                                  ("member", LIBRARY, member)]:
        for raw in (False, True):
            s.peer("updates.validate.demo", BUNDLE, True)
            if method == "member":
                s.peer("updates.member.demo", BUNDLE, LIBRARY)
            result = dict(version="1.1.0", path=str(path), size=len(payload))
            s.call(method + ("_bytes" if raw else ""), "demo", payload if raw else result)
    s.call("execute", dict(id="demo", action="rollback"),
           dict(id="demo", version="1.0.0", status="selected"))
    s.call("selected_bytes", "demo", b"")
    s.run(subset=True)
    assert (root / "active/local.so").read_bytes() == LIBRARY
    assert member.read_bytes() == LIBRARY

    # The native CLI lines may interleave with buffered consumer event frames.
    def cli_output(data):
        description = f"demo\tdemo/1\t{TARGET}\t1.0.0\n".encode()
        status = b"demo 1.0.0\n"
        assert data.count(description) == data.count(status) == 1, data
        assert data.index(description) < data.index(status)
        return data.replace(description, b"").replace(status, b"")

    s = Scenario("updates", dict(modules=[dict(DEMO, validate="peer")]))
    s.call("describe", "demo", None)
    s.call("command", dict(id="demo", action="status"), None)
    s.run(subset=True, stdout=cli_output)


def run(Scenario):
    names = ("STREAMING_MODULES", "STREAMING_MODULAR_HOST", "STREAMING_MODULAR_CLIENT")
    previous = {key: os.environ.pop(key) for key in names if key in os.environ}
    try:
        with TemporaryDirectory(dir=Path.cwd()) as temp:
            console(Scenario)
            registrations(Scenario, Path(temp))
            releases(Scenario, Path(temp))
    finally:
        for key in names:
            os.environ.pop(key, None)
        os.environ.update(previous)
