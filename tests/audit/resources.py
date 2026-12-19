"""Measure fresh, isolated macOS processes using proc_pid_rusage. No Apple account."""
import json
from pathlib import Path
import plistlib
import random
import shutil
import sqlite3
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import zipfile
import zlib

BIN = Path("build/resources").resolve()
SANDBOX = r'''(version 1) (allow default)
  (deny file-read* file-write* (subpath (param "REAL_HOME")))
  (deny mach-lookup (global-name-regex #"^com\.apple\.cfprefsd"))
  (deny network*)'''


def sample(proc):
    output = subprocess.check_output([BIN/"usage", str(proc.pid)])
    return list(map(float, output.split()))


def fixture(root):
    exe = root/"Demo"
    subprocess.run(["clang", "-arch", "arm64", "-x", "c", "-", "-o", exe],
                   input=b"int main(void){return 0;}", check=True)

    def chunk(tag, data):
        return struct.pack(">I", len(data))+tag+data+struct.pack(">I", zlib.crc32(tag+data))

    size = 512
    pixels = random.Random(42).randbytes(size*size*3)
    icon = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)) +
            chunk(b"IDAT", zlib.compress(b"".join(b"\0"+pixels[i:i+size*3] for i in range(0, len(pixels), size*3)))) +
            chunk(b"IEND", b""))
    for i in range(25):
        with zipfile.ZipFile(root/f"{i}.ipa", "w") as archive:
            base = "Payload/Demo.app/"
            archive.writestr(base+"Info.plist", plistlib.dumps(dict(
                CFBundleIdentifier=f"org.test.demo{i}", CFBundleExecutable="Demo")))
            with archive.open(base+"Demo", "w") as out:
                out.write(exe.read_bytes())
                if i == 0:
                    block = bytes(range(256))*4096
                    for _ in range(128):
                        out.write(block)
            if i:
                archive.writestr(base+"Icon.png", icon)


def run(root, version, scenario):
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        home = Path(tmp)
        ui = scenario == "icons"
        shutil.copy(BIN/version, home/"quantloadlyd")
        if ui:
            shutil.copy(BIN/("swift"+version), home/"probe")
        command = [home/"probe"] if ui else [home/"quantloadlyd", "serve", "--stdio"]
        proc = subprocess.Popen(["/usr/bin/sandbox-exec", "-D", f"REAL_HOME={Path.home()}",
                                 "-p", SANDBOX, *command], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                env=dict(HOME=tmp, CFFIXED_USER_HOME=tmp, TMPDIR=tmp,
                                         PATH="/usr/bin:/bin", RUST_LOG="error"))

        def send(line):
            proc.stdin.write(line.encode()+b"\n")
            proc.stdin.flush()
            return proc.stdout.readline()

        def rpc(method, **params):
            line = send(json.dumps(dict(jsonrpc="2.0", method=method, params=params, id=1)))
            return json.loads(line)["result"]

        try:
            if ui:
                assert proc.stdout.readline() == b"ready\n"
            else:
                assert rpc("daemon.hello")["protocol"] == 1
            if scenario == "inventory":
                with sqlite3.connect(home/"Library/Application Support/Quantloadly/state.db") as db:
                    db.executemany("""INSERT INTO managed_apps
                        (id, device_udid, apple_id, team_id, original_bundle_id, signed_bundle_id,
                         app_name, ipa_storage_path, recipe_json, signing_mode, profile_expires_at, revision)
                        VALUES (?, 'fixture', 'test@example.org', 'T', ?, ?, 'Demo', ?, '{}',
                                'apple_id_sideload', '2030-01-01T00:00:00Z', 'rev')""",
                                   [(str(i), f"org.demo{i}", f"org.demo{i}.T", str(home/"missing")) for i in range(1000)])
            start = sample(proc)
            if scenario == "inspect":
                for _ in range(5):
                    report = rpc("ipa.inspect", path=str(root/"0.ipa"))
                    assert report["bundle_id"] == "org.test.demo0" and not report["errors"]
            elif scenario == "inventory":
                for _ in range(15):
                    view = rpc("apps.list")
                    assert len(view["apps"]) == len(view["installations"]) == 1000
            elif scenario == "icons":
                for i in range(1, 25):
                    assert send(str(root/f"{i}.ipa")).strip() == f"org.test.demo{i}".encode()
            else:
                time.sleep(5)
            end = sample(proc)
            return dict(mib=end[0]/2**20, peak_mib=end[1]/2**20, energy_mj=(end[2]-start[2])/1e6,
                        cpu_ms=end[3]-start[3], wakeups=end[4]-start[4], instructions=end[5]-start[5])
        finally:
            proc.stdin.close()
            proc.wait(timeout=15)
            assert proc.returncode == 0


def main():
    rounds = int(sys.argv[1]) if len(sys.argv) > 1 else 5
    results = {}
    with tempfile.TemporaryDirectory(dir="/private/tmp") as directory:
        root = Path(directory)
        fixture(root)
        for scenario in ("inspect", "inventory", "icons", "idle"):
            groups = {"before": [], "after": []}
            for i in range(rounds):
                for version in list(groups)[::(-1 if i % 2 else 1)]:
                    data = run(root, version, scenario)
                    print(scenario, version, json.dumps(data), flush=True)
                    groups[version].append(data)
            results[scenario] = {v: {k: statistics.median(row[k] for row in rows) for k in rows[0]}
                                 for v, rows in groups.items()}
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
