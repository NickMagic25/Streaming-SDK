"""Exercise signed native policy publication, activation, rejection and rollback on Linux."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from publish import publish


def test(exe, root, player):
    key = root / "test.key"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    pub = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    cfg = root / "modules.json"
    cfg.write_text("{}")
    feed = root / "feed"
    env = dict(os.environ, STREAMING_MODULES=str(cfg))

    def run(action):
        if player is not None and action not in ("probe", "probe-bundled"):
            cmd = [player, "modules", action]
            if action != "list":
                cmd.append("client.input-policy")
            text = subprocess.check_output(cmd, env=env, text=True)
            if action == "list":
                return next(line for line in text.splitlines() if line.startswith("client.input-policy\t"))
            return text.strip()
        return subprocess.check_output([exe, action], env=env, text=True).strip()

    name, abi, target, _ = run("list").split()
    assert (name, abi) == ("client.input-policy", "client-input-policy/1")
    cfg.write_text(json.dumps({name: dict(native=True, key=pub[-32:].hex(), repository=str(feed))}))

    def sample():
        return json.loads(run("probe"))

    baseline = sample()
    assert baseline == dict(disconnect=True, motion=[2, 2, 1, 1], shortcut=ord("z"),
                            button=3, wheel=9, rumble=[20, 40], duration_ms=200, stop=[0, 0],
                            waveform=[1, 0, 2, 0, 3, 0, 0, 0, 0, 0, 0, 0])
    lib = root / "test.so"
    subprocess.run(["rustc", "--edition=2024", "--crate-type=cdylib", HERE / "provider.rs",
                    "-o", lib], check=True)
    publish(feed, key, lib, name, abi, target, "0.1.1")
    run("update")
    assert sample() == baseline

    build = ["cc", "-shared", "-fPIC", "-std=c11", "-Werror", "-Wall", "-Wextra",
             "-I", HERE, HERE / "tests/custom.c", "-o", lib]
    subprocess.run(build, check=True)
    publish(feed, key, lib, name, abi, target, "0.1.2")
    run("check")
    assert sample() == baseline
    run("update")
    changed = sample()
    assert changed == dict(disconnect=False, motion=[7, -7, 1, 0], shortcut=ord("m"),
                           button=4, wheel=8, rumble=[21, 41], duration_ms=200, stop=[0, 0],
                           waveform=[2, 0, 3, 0, 5, 0, 0, 0, 0, 0, 0, 0])

    # The isolated player pins its bundled policy before starting its devices.
    # A valid signed native replacement remains available for the next process.
    assert json.loads(run("probe-bundled")) == baseline
    assert sample() == changed

    subprocess.run([*build, "-DSHORT_TABLE"], check=True)
    publish(feed, key, lib, name, abi, target, "0.1.3")
    run("update")
    assert sample() == baseline
    run("rollback")
    assert sample() == changed
    selected = root / "modules.installed" / name / target
    for file in selected.glob("*.so"):
        file.write_bytes(b"broken")
    assert sample() == baseline
    print("Signed input policy selection, isolated mode, ABI fallback, rollback and digest rejection passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        player = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
        test(Path(sys.argv[1]).resolve(), Path(tmp), player)
