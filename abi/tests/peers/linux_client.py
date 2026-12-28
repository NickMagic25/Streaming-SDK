"""Loopback client tests. Only the SDK's synthetic peers and a private profile are used."""
from contextlib import contextmanager
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import os
from pathlib import Path
import runpy
from socketserver import TCPServer
from tempfile import TemporaryDirectory
from threading import Event, Thread
from types import SimpleNamespace
from unittest.mock import patch
from urllib.parse import urlsplit


TESTS = Path(__file__).resolve().parents[3] / "runtime/tests"
APP = "org.example.loopback"
LOCAL = ("127.0.0.1", 0)


@contextmanager
def serving(server):
    worker = Thread(target=server.serve_forever, args=(0.01,), daemon=True)
    worker.start()
    try:
        yield
    finally:
        server.shutdown()
        worker.join()


def config(root, plugins):
    return dict(name="Loopback viewer", id=APP, private_data=str(root / "config"),
                bundled_plugins=str(plugins.resolve()))


class Advertisement(BaseHTTPRequestHandler):
    """Cleartext candidate. The actual paired library is served by the SDK's TLS fixture."""
    def log_message(self, *args):
        pass

    def do_GET(self):
        host = self.server
        host.requests.append(urlsplit(self.path).path)
        data = (f'<root status_code="200"><hostname>Test</hostname><uniqueid>{host.identity}</uniqueid>'
                '<state>TEST_SERVER_FREE</state><currentgame>0</currentgame>'
                '<appversion>7.1.0.0</appversion><PairStatus>0</PairStatus>'
                f'<HttpsPort>{host.port}</HttpsPort></root>').encode()
        if host.requests[-1] == "/pair":
            data = b'<root status_code="200"><paired>0</paired></root>'
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def declined(Scenario, root, ad, plugins):
    # A provider can decline after requesting a PIN. The callback must deliver
    # four ASCII digits synchronously, and no trusted profile may be created.
    address = f"127.0.0.1:{ad.server_port}"
    (root / "config").mkdir(mode=0o700, parents=True)
    s = Scenario("client", config(root, plugins))
    s.peer("client.pin", lambda pin: len(pin) == 4 and pin.isdigit())
    s.error("pair_host", address, 2, b"host declined the pairing stage")
    s.call("host_status", address, dict(status="candidate"))
    with serving(ad):
        s.run(subset=True)
    assert ad.requests == ["/serverinfo", "/pair", "/serverinfo"], ad.requests
    pending = root / "config" / APP / f"127.0.0.1_{ad.server_port}.pending"
    assert pending.is_file() and not pending.with_suffix(".pair").exists()


def gamestream(Scenario, root):
    f = SimpleNamespace(**runpy.run_path(str(TESTS / "test-client-protocol.py")))
    with HTTPServer(LOCAL, Advertisement) as ad, HTTPServer(LOCAL, f.Peer) as tls:
        f.pair(root, tls, storage_id=APP)
        ad.identity, ad.port, ad.requests = f.HOST, tls.server_port, []
        tls.flags, tls.requests = f.PAIRED, []
        address = f"127.0.0.1:{ad.server_port}"

        # Simulate interruption after the fixture authenticated the client but
        # before the SDK committed the profile. Recovery requires a fresh pinned
        # mutual TLS serverinfo request. This does not simulate a live PIN entry.
        private = root / "config" / APP
        fixture = private / f"127.0.0.1_{tls.server_port}.pair"
        original = fixture.read_text()
        _, host_id, _, *identity = original.splitlines()
        fingerprint = sha256(bytes.fromhex(identity[-1])).hexdigest()
        pending = fixture.rename(private / f"127.0.0.1_{ad.server_port}.pending")
        pending.write_text("\n".join(["tsuki-pending-v1", address, host_id,
                                      fingerprint, *identity, ""]))
        plugins = root / "empty"
        plugins.mkdir(mode=0o700)
        declined(Scenario, root / "declined", ad, plugins)
        ad.requests.clear()
        s = Scenario("client", config(root, plugins))
        idle = dict(fields=None, run=None, name="Test", id=f.HOST, state="TEST_SERVER_FREE",
                    app=0, version="7.1.0.0", gfe_version=None, codecs=0, https_port=ad.port,
                    sleep_supported=False, paired_session_control=False, legacy_pyrowave=False,
                    addresses=[""] * 4, paired=False, activity="Idle")
        s.call("host_status", address, dict(status="candidate"))
        s.call("probe", address, dict(server=idle, apps=[]))
        s.call("require_idle", result=None)
        s.call("session_action", [42, False], dict(action="Launch", resume=False))
        s.error("session_action", [42, True], 2,
                b"the app is no longer reported running; refresh the library to launch it")
        request = dict(address=address, host_id=host_id, fingerprint=fingerprint)
        s.call("pair", request, None)
        s.error("pair", request, 2,
                b"a pairing profile already exists and was left intact; use list to verify it")
        s.call("host_status", address, dict(status="paired", identity=f.HOST))
        busy = dict(idle, app=42, state="TEST_SERVER_BUSY", codecs=1, https_port=47984,
                    paired=True, paired_session_control=True, activity="ReportedApp")
        apps = [dict(id=i, identity=None, title=title, details=None)
                for i, title in [(42, "Play"), (43, "Other")]]
        s.call("library", address, dict(server=busy, apps=apps))
        s.error("require_idle", code=2, diagnostic=b"host does not report an idle session")
        s.call("session_action", [42, True], dict(action="ResumePaired", resume=True))
        s.error("session_action", [43, None], 2, b"the host reports a different running app")
        s.call("catalog", address, dict(address=address, identity=f.HOST, generation=1, name="Test",
               idle=False, apps=[dict(id=str(a["id"]), title=a["title"], running=a["id"] == 42)
                                 for a in apps]))
        s.error("quit_app", dict(generation=1, id="43"), 2,
                b"selected app is not running in this library")
        s.call("quit_app", dict(generation=1, id="42"), None)
        s.error("cover", dict(generation=1, id="42"), diagnostic=b"missing or stale catalog")
        with serving(ad), serving(tls):
            s.run(subset=True)
        # OpenSSL versions can encode the same generated private key differently.
        # The authenticated requests above prove the key matches the client cert.
        saved = pending.with_suffix(".pair").read_text().splitlines()
        assert not pending.exists() and len(saved) == 7
        assert saved[:5] == original.splitlines()[:5] and saved[-1] == identity[-1]
        assert ad.requests == ["/serverinfo"] * 3, ad.requests
        info, listing = ("/serverinfo", {}), ("/applist", {})
        assert tls.requests == [info, info, info, listing, info, listing, info,
                                ("/cancel", {"pairedSessionApp": ["42"]})], tls.requests


def connected(raw):
    # The SDK and the binding may flush stdout in different orders.
    message = b"live media connection started\n"
    assert raw.count(message) == 2
    return raw.replace(message, b"")


def packaged(Scenario, root):
    f = SimpleNamespace(**runpy.run_path(str(TESTS / "test-stream-providers.py")))
    log, payload = root / "events", root / "payload"
    with TCPServer(LOCAL, f.Peer) as peer:
        peer.external, peer.paired, peer.running = True, False, False
        peer.identity, peer.mode, peer.done = f.IDENTITY, "headless", Event()
        peer.errors, peer.events, peer.ops, peer.selections = [], [], [], []
        os.environ.update(TEST_LOG=str(log), M7_TEST_OUTPUT=str(payload),
                          TEST_PORT=str(peer.server_address[1]))
        s = Scenario("client", config(root, Path("client-stream")))
        address = f.ADDRESS
        s.call("discover", result=dict(hosts=[f.DISCOVERY]))
        s.call("browse", 0, [f.DISCOVERY])
        s.call("host_status", address, dict(status="candidate"))
        s.call("pair_host", address, None)
        s.call("host_status", address, dict(status="paired", identity=f.IDENTITY))

        def catalog(generation, identity, running):
            s.call("catalog", address, dict(generation=generation, address=address, identity=identity,
                   name="Room", idle=not running, apps=[dict(id=f.APP, title="Paint", running=running)]))
            return dict(generation=generation, id=f.APP)

        first = catalog(1, f.IDENTITY, False)
        s.call("cover", first, b"art\0work")
        options = dict(video=dict(mode="1280x720x60", profile="h264"),
                       host_speakers=True, channel_mask="0x33", resume=False)
        s.call("stream", dict(address=address, app=f.APP,
                              options=dict(options, library_host=f.IDENTITY)), None)
        second = catalog(2, f.IDENTITY, True)
        s.error("cover", first, diagnostic=b"missing or stale catalog")
        resume = dict(selection=second, options=dict(options, resume=True))
        s.call("stream_app", resume, None)

        # The simulated room changes identity at the same address. All three
        # operations must still present the selected catalog's original identity.
        s.call("host_status", address, dict(status="paired", identity=f.REPLACEMENT))
        for method, request, operation in [("cover", second, "ui-cover-v2"),
                                           ("quit_app", second, "ui-quit-session-v1"),
                                           ("stream_app", resume, "authorize")]:
            s.error(method, request, 2, f"protocol provider failed {operation} (-1)".encode())
        fresh = catalog(3, f.REPLACEMENT, True)
        s.call("cover", fresh, b"art\0work")
        s.call("quit_app", fresh, None)
        s.error("cover", fresh, diagnostic=b"missing or stale catalog")
        catalog(4, f.REPLACEMENT, False)
        with serving(peer):
            s.run(subset=True, stdout=connected)
        assert not peer.errors and peer.done.is_set() and not peer.running, peer.errors
        assert peer.selections == [
            ("ui-cover-v2", f.IDENTITY, True), ("authorize", f.IDENTITY, True),
            ("authorize", f.IDENTITY, True), ("ui-cover-v2", f.IDENTITY, False),
            ("ui-quit-session-v1", f.IDENTITY, False), ("authorize", f.IDENTITY, False),
            ("ui-cover-v2", f.REPLACEMENT, True), ("ui-quit-session-v1", f.REPLACEMENT, True),
        ], peer.selections
        assert peer.ops.count("enter") == 2 and payload.read_bytes() == f.OTHER * 2
        events = log.read_text().splitlines()
        assert events.count("host-provider open") == events.count("host-provider close") == len(peer.ops) - 2
        session = [line for line in events if line.startswith("session-provider ")]
        assert session == [f"session-provider {step}" for step in ("open", "start", "stop", "close")] * 2


def run(Scenario):
    with TemporaryDirectory(dir=Path.cwd()) as temp, patch.dict(os.environ):
        root = Path(temp)
        for key in ("STREAMING_MODULES", "STREAMING_MODULAR_CLIENT", "TEST_DECLINE_START",
                    "TEST_SHORT", "TEST_NO_EVENT", "M7_NO_SUBMIT"):
            os.environ.pop(key, None)
        os.environ.update(HOME=temp, XDG_CONFIG_HOME=str(root / "config"),
                          XDG_DATA_HOME=str(root / "data"), SDL_VIDEODRIVER="unavailable",
                          SDL_AUDIODRIVER="dummy")
        gamestream(Scenario, root)
        packaged(Scenario, root)
