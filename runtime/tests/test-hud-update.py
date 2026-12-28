"""Prove signed HUD replacement and rollback with an unchanged Linux player."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

SDK = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(SDK / "modules"))
from publish import publish


def test(root, exe):
    digest = hashlib.sha256(exe.read_bytes()).digest()
    key = root / "test.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    der = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    config = root / "modules.json"
    name = "client.hud"
    config.write_text(json.dumps({name: dict(key=der[-32:].hex(), repository=str(root / name), native=True)}))
    env = dict(os.environ, STREAMING_MODULES=str(config), HOME=str(root),
               XDG_CONFIG_HOME=str(root / "cfg"), XDG_DATA_HOME=str(root / "data"),
               SDL_VIDEODRIVER="dummy", SDL_RENDER_DRIVER="software")

    def run(*args):
        result = subprocess.run([exe, *args], env=env, text=True, capture_output=True, timeout=35)
        assert result.returncode == 0, (args, result.stdout, result.stderr)
        return result.stdout + result.stderr

    row, = (line.split() for line in run("modules", "list").splitlines() if line.startswith(name + "\t"))
    _, contract, target, base = row
    assert contract == "hud-presentation/1"
    provider = root / "hud.so"
    source = r"""
#define ml_hud_format_v1 streaming_test_compact_hud_format
#include "compact.c"
#undef ml_hud_format_v1
int32_t ml_hud_format_v1(const void *sample, void *content) {
    const M7HudSampleV1 *s = sample;
    M7HudContentV1 *out = content;
    if (!streaming_test_compact_hud_format(sample,content) || !s->stats->rendered) return 1;
    out->count = 1;
    snprintf(out->text[0], sizeof out->text[0], "HUD callback %ux%u",s->width,s->height);
    fprintf(stderr,"%s\n",out->text[0]);
    return 1;
}
"""
    subprocess.run(["cc", "-std=c11", "-fPIC", "-shared", "-I", SDK / "modules/hud",
                    "-x", "c", "-", "-o", provider], input=source, text=True, check=True)
    publish(root / name, key, provider, name, contract, target, "7.0.1")
    assert "available" in run("modules", "check", name)
    assert base in run("modules", "status", name)
    run("modules", "update", name)
    marker = "HUD callback 3840x2160"
    env["M7_CORE_SANDBOX"] = "on"
    assert marker not in run("demo-video", "--stats", "--decoder=software")
    env["M7_CORE_SANDBOX"] = "off"
    assert marker in run("demo-video", "--stats", "--decoder=software")
    run("modules", "rollback", name)
    assert base in run("modules", "status", name)
    assert marker not in run("demo-video", "--stats", "--decoder=software")
    assert hashlib.sha256(exe.read_bytes()).digest() == digest
    print("Signed HUD callback observed on decoded frames, rollback restored bundled HUD")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as scratch:
        test(Path(scratch), Path(sys.argv[1]).resolve())
