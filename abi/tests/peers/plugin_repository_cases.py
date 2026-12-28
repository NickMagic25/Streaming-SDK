"""Follow two signed, data-only plugin releases through both application APIs."""
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import ssl
import subprocess
from tempfile import TemporaryDirectory
from unittest.mock import patch

from linux_client import LOCAL, serving


PLUGIN = "example.buttons"
CONTRACT = "controller/face-map/1"
PICK = "core.video-filter.first"


class Directory(BaseHTTPRequestHandler):
    """Only the selected release's exact paths are served."""
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.server.requests.append(self.path)
        data = self.server.release.get(self.path)
        if data is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def openssl(root, *args):
    return subprocess.check_output(["openssl", *args], cwd=root, stderr=subprocess.PIPE)


def tls(root, cert):
    # A process-local root scoped to these child processes. The endpoint
    # checks the certificate's IP address and also the Ed25519 publisher pin.
    req = ("req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes")
    openssl(root, *req, "-x509", "-days", "1", "-subj", "/CN=Fixture CA",
            "-addext", "basicConstraints=critical,CA:TRUE", "-keyout", "ca.key", "-out", cert)
    openssl(root, *req, "-subj", "/CN=Loopback", "-keyout", "site.key", "-out", "site.csr")
    (root / "extensions").write_text("subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n")
    openssl(root, "x509", "-req", "-in", "site.csr", "-CA", cert, "-CAkey", "ca.key",
            "-set_serial", "2", "-days", "1", "-extfile", "extensions", "-out", "site.crt")
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(root / "site.crt", root / "site.key")
    return ctx


def release(root, key, serial, buttons):
    def sign(data):
        (root / "message").write_bytes(data)
        return openssl(root, "pkeyutl", "-sign", "-rawin", "-inkey", "publisher", "-in", "message")

    module = f"tsuki-module/1\n{CONTRACT}\n{PLUGIN}\n".encode() + bytes(buttons)
    digest = sha256(module).hexdigest()
    manifest = dict(id=PLUGIN, name="Buttons", description="Face map", publisher="Fixture",
                    category="Input", version=f"{serial}.0.0", contract=CONTRACT, sha256=digest)
    catalog = json.dumps(dict(schema=1, serial=serial, name="Fixture",
                              description="Controller maps", plugins=[manifest]))
    index = dict(key=key.hex(), catalog=catalog, signature=sign(catalog.encode()).hex())
    return {"/index.json": json.dumps(index).encode(),
            f"/artifacts/{digest}.m7": module,
            f"/artifacts/{digest}.sig": sign(module)}


def profile(root, domain):
    data = root / domain
    bundle = data / "bundle"
    bundle.mkdir(parents=True)
    # Metadata alone must be enough to choose a provider. Neither file is executable.
    for name in ("first", "second"):
        plugin = f"core.video-filter.{name}"
        manifest = dict(id=plugin, name=name, contract="video-filter/1")
        (bundle / f"video-filter.{name}.json").write_text(json.dumps(manifest))
        (bundle / f"{plugin}.so").touch()
    config = dict(id="org.example.fixture", version="1.0.0",
                  private_data=str(data), bundled_plugins=str(bundle))
    if domain == "client":
        config["name"] = "Fixture"
    return config


def selected(raw):
    return any(item["claim"] == "video-filter" and not item["needed"] and item["active"] == [PICK]
               for item in json.loads(raw)["choices"])


def exercise(Scenario, domain, root, server, fingerprint, releases):
    def method(action):
        if domain == "repository":
            return action
        suffix = "_repository" if action in ("preview", "trust", "refresh", "remove") else ""
        return f"plugins.{action}{suffix}"

    address = f"https://127.0.0.1:{server.server_port}/"
    config = profile(root, domain)
    server.requests = []
    server.release = releases[0]
    s = Scenario(domain, config)
    s.call(method("choose"), ["video-filter", PICK], selected)
    s.call(method("preview"), address, lambda raw: json.loads(raw)["fingerprint"] == fingerprint)
    s.call(method("trust"), [address, fingerprint], lambda raw: any(
        row["address"] == address and row["fingerprint"] == fingerprint and not row["official"]
        and row["status"] == "Trusted" for row in json.loads(raw)["repositories"]))
    s.call(method("install"), [address, PLUGIN], lambda raw: (
        json.loads(raw)["installed"][0]["version"] == "1.0.0"))
    s.run(subset=True)

    server.release = releases[1]
    s = Scenario(domain, config)
    s.call(method("state"), result=selected)
    s.call(method("refresh"), address, lambda raw: (
        json.loads(raw)["installed"][0]["updateAvailable"] is True))

    def updated(raw):
        (row,) = json.loads(raw)["installed"]
        return (row["id"] == PLUGIN and row["version"] == "2.0.0" and row["repo"] == address
                and row["packageStatus"] == "verified" and row["updateAvailable"] is False)

    s.call(method("update"), PLUGIN, updated)
    if domain == "repository":
        s.call("store.verify", PLUGIN, None)
        s.call("artifact", [address, PLUGIN, None], dict(id=PLUGIN, contract=CONTRACT))
        s.call("map", 0x1000, 0x4000)
        s.call("release", result=None)
    s.call(method("uninstall"), PLUGIN, lambda raw: json.loads(raw)["installed"] == [])
    s.call(method("remove"), address, lambda raw: all(
        row["official"] for row in json.loads(raw)["repositories"]))
    s.run(subset=True)

    expected = ["/index.json", *releases[0], *releases[1]]
    if domain == "repository":
        expected.extend(list(releases[1])[1:])
    assert server.requests == expected, server.requests


def run(Scenario):
    with TemporaryDirectory(dir=Path.cwd()) as temp, patch.dict(os.environ):
        root = Path(temp).resolve()
        cert = root / "test-ca.pem"
        with TemporaryDirectory(dir=root) as work:
            keys = Path(work)
            ctx = tls(keys, cert)
            openssl(keys, "genpkey", "-algorithm", "Ed25519", "-out", "publisher")
            key = openssl(keys, "pkey", "-in", "publisher", "-pubout", "-outform", "der")[-32:]
            releases = (release(keys, key, 1, [1, 0, 3, 2]), release(keys, key, 2, [2, 3, 0, 1]))

        # All private key files are gone before a consumer opens its profile.
        for name in ("STREAMING_MODULES", "STREAMING_MODULAR_CLIENT", "SSL_CERT_DIR"):
            os.environ.pop(name, None)
        os.environ["SSL_CERT_FILE"] = str(cert)
        with HTTPServer(LOCAL, Directory) as server:
            server.socket = ctx.wrap_socket(server.socket, server_side=True)
            with serving(server):
                for domain in ("repository", "client"):
                    exercise(Scenario, domain, root, server, sha256(key).hexdigest(), releases)
