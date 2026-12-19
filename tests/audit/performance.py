"""Run on macOS with paths to one or more Release daemons. Uses only synthetic data."""
import json
from pathlib import Path
import plistlib
import random
import sqlite3
from statistics import median
import subprocess
import sys
import tempfile
import time
import zipfile


def resources():
    generator = random.Random(42)
    for index in range(64):
        if index < 48:
            yield f"Resources/file{index}.car", generator.randbytes(1024 * 1024)
        else:
            yield f"Resources/file{index}.dat", bytes(range(256)) * 4096


def measure(action, count=21):
    result = action()
    samples = []
    for _ in range(count):
        start = time.perf_counter_ns()
        value = action()
        samples.append(time.perf_counter_ns() - start)
        assert value == result
    return median(samples) / 1e6, result


def bench(binary, root):
    home = root / "home"
    home.mkdir()
    env = dict(RUST_LOG="error", HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=str(home), PATH="/usr/bin:/bin")
    cmd = [binary, "serve", "--stdio"]

    def rpc(method, **params):
        request = dict(jsonrpc="2.0", id=1, method=method, params=params)
        proc.stdin.write(json.dumps(request).encode() + b"\n")
        proc.stdin.flush()
        while True:
            frame = json.loads(proc.stdout.readline())
            if "error" in frame:
                raise RuntimeError(frame["error"])
            if "result" in frame:
                return frame["result"]

    def export():
        output = root/"export.ipa"
        output.unlink(missing_ok=True)
        job = rpc("job.start", ipa_path=str(root/"test.ipa"), install_on_local_mac=False,
                  signing_mode="export_ipa", export_path=str(output), export_signed=True,
                  auto_refresh=False, ignore_preflight_errors=False, upload_chunk_mb=4,
                  recipe=dict(enable_file_sharing=False, remove_device_limitations=False,
                              remove_all_plugins=False, remove_plugins=[], info_plist_overrides={},
                              info_plist_removals=[], inject_tweaks=[]))
        while True:
            progress = json.loads(proc.stdout.readline())["params"]
            if progress["terminal"]:
                assert progress["job_id"] == job["job_id"] and progress["stage"] == "completed", progress
                assert output.is_file()
                return progress["stage"]

    times = {}
    for size in (0, 100, 1000):
        proc = subprocess.Popen(cmd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        try:
            assert rpc("daemon.hello")["protocol"] == 1
            if not size:
                times["settings"], _ = measure(lambda: rpc("settings.get"), 101)
                times["inspect"], report = measure(lambda: rpc("ipa.inspect", path=str(root/"test.ipa")), 11)
                assert report["bundle_id"] == "com.example.fixture" and report["errors"] == []
                times["signed_export"], _ = measure(export, 5)
                with zipfile.ZipFile(root/"export.ipa") as output:
                    assert output.testzip() is None
                    assert all(output.read("Payload/Fixture.app/"+name) == data
                               for name, data in resources())
            else:
                with sqlite3.connect(home/"Library/Application Support/Quantloadly/state.db") as db:
                    db.execute("DELETE FROM managed_apps")
                    db.executemany("""INSERT INTO managed_apps
                        (id,device_udid,apple_id,team_id,original_bundle_id,signed_bundle_id,
                        app_name,ipa_storage_path,recipe_json,signing_mode,profile_expires_at,revision)
                        VALUES (?, 'fixture','demo@example.org','TEAM',?,?,'Demo',?, '{}',
                        'apple_id_sideload','2030-01-01T00:00:00+00:00','test')""",
                        [(str(i), f"com.app{i}", f"com.app{i}.team", str(home/"missing")) for i in range(size)])
            times[f"apps{size}"], inventory = measure(lambda: rpc("apps.list"))
            assert len(inventory["apps"]) == len(inventory["installations"]) == size
            assert all("recipe_json" not in row and "ipa_storage_path" not in row for row in inventory["apps"])
        finally:
            proc.stdin.close()
            proc.wait(timeout=10)
    times["cli"], cli = measure(lambda: subprocess.check_output([binary, "cli", "inspect", root/"test.ipa"], env=env), 11)
    assert json.loads(cli) == report
    print(json.dumps(dict(binary=str(binary), milliseconds=times)), flush=True)
    return report, inventory


def main():
    previous = None
    for binary in sys.argv[1:]:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            subprocess.run(["clang", "-arch", "arm64", "-x", "c", "-", "-o", root/"Fixture"],
                           input=b"int main(void){return 0;}", check=True)
            with zipfile.ZipFile(root/"test.ipa", "w") as ipa:
                base = "Payload/Fixture.app/"
                ipa.writestr(base+"Info.plist", plistlib.dumps(dict(
                    CFBundleIdentifier="com.example.fixture", CFBundleExecutable="Fixture")))
                ipa.write(root/"Fixture", base+"Fixture")
                for name, data in resources():
                    ipa.writestr(base+name, data)
            result = bench(binary, root)
            if previous is not None:
                assert previous == result
            previous = result


if __name__ == "__main__":
    main()
