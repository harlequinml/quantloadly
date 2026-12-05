#!/usr/bin/env python3
"""Measure a local arm64 Release daemon against synthetic IPAs."""

import argparse
import contextlib
import json
import math
import os
from pathlib import Path
import plistlib
import random
import selectors
import signal
import socket
import statistics
import struct
import subprocess
import tempfile
import time
import zipfile
import zlib


def tool(*arguments, env):
    return subprocess.check_output(arguments, env=env, text=True, timeout=15)


@contextlib.contextmanager
def daemon(arguments, env, **streams):
    with subprocess.Popen(arguments, env=env, start_new_session=True, **streams) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=3)


def request(method, number=1, params=None):
    return (json.dumps({"jsonrpc": "2.0", "id": number, "method": method,
                        "params": params or {}}) + "\n").encode()


def fixture(root, env):
    source = root / "main.c"
    source.write_text("int main(void) { return 0; }\n")
    binary = root / "Fixture"
    tool("/usr/bin/clang", "-arch", "arm64", "-o", binary, source, env=env)
    info = """<?xml version="1.0"?><plist version="1.0"><dict>
    <key>CFBundleExecutable</key><string>Fixture</string>
    <key>CFBundleIdentifier</key><string>com.example.perffixture</string>
    <key>MinimumOSVersion</key><string>15.0</string>
    </dict></plist>"""
    for blocks in [0, 200]:
        path = root / f"fixture-{blocks}.ipa"
        with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_STORED) as archive:
            archive.write(binary, "Payload/Fixture.app/Fixture")
            archive.writestr("Payload/Fixture.app/Info.plist", info)
            if blocks:
                with archive.open("Payload/Fixture.app/video.mp4", "w") as asset:
                    sample = b"q" * (1024 * 1024)
                    for _ in range(blocks):
                        asset.write(sample)


def percentile(samples, fraction):
    return sorted(samples)[math.ceil(len(samples) * fraction) - 1]


def swift_inspection_comparison(daemon_binary, root, baseline, samples_per_run):
    repo = Path(__file__).resolve().parents[2]
    swift = repo / "macos/Quantloadly/Sources/IPCClient"
    prior = root / "Baseline.swift"
    prior.write_bytes(subprocess.check_output(
        ["git", "show", f"{baseline}:macos/Quantloadly/Sources/IPCClient/IPCClient.swift"],
        cwd=repo,
    ))
    binaries = {"before": root / "before", "after": root / "after"}
    for variant, source in [("before", prior), ("after", swift / "IPCClient.swift")]:
        subprocess.run(
            ["swiftc", "-O", source, swift / "IPCModels.swift",
             Path(__file__).with_name("MeasureIPAInspection.swift").resolve(),
             "-o", binaries[variant]], check=True, timeout=60,
        )

    def png_chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    width, height = 1024, 1023
    rng = random.Random(0)
    pixels = b"".join(b"\0" + rng.randbytes(width * 4) for _ in range(height))
    png = b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
    png += png_chunk(b"IDAT", zlib.compress(pixels, 1))
    padding = 4 * 1024 * 1024 - len(png) - 24
    png += png_chunk(b"tEXt", b"Comment\0" + b"x" * (padding - 8)) + png_chunk(b"IEND", b"")
    assert len(png) == 4 * 1024 * 1024
    fixture_path = root / "icon.ipa"
    with zipfile.ZipFile(fixture_path, "w") as archive:
        archive.writestr("Payload/Fixture.app/Info.plist",
                         plistlib.dumps({"CFBundleIdentifier": "com.example.perffixture"}))
        archive.writestr("Payload/Fixture.app/Icon.png", png)

    results = {variant: [] for variant in binaries}
    for run in range(3):
        order = ("before", "after") if run % 2 == 0 else ("after", "before")
        for variant in order:
            home = root / f"{variant}-{run}"
            home.mkdir(mode=0o700)
            raw = subprocess.check_output(
                [binaries[variant], daemon_binary, home, str(samples_per_run + 1), fixture_path],
                text=True, timeout=120,
            )
            times = [float(line) for line in raw.splitlines()][1:]
            results[variant].extend(times)
            print(f"{variant} run {run + 1} p50={statistics.median(times):.2f} ms", flush=True)
    for variant, times in results.items():
        print(f"Swift 4 MiB icon inspection ({variant}) n={len(times)} "
              f"p50={statistics.median(times):.2f} ms p95={percentile(times, .95):.2f} ms")


def socket_measurements(binary, root, env):
    launch = []
    hello = []
    inspection = []
    large_inspection = []
    counts = []
    for iteration in range(5):
        path = root / f"sock-{iteration}"
        started = time.perf_counter()
        with daemon([binary, "serve", "--socket", path, "--idle-timeout-secs", "2"],
                    env, stderr=subprocess.DEVNULL) as process:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.settimeout(3)
                while True:
                    try:
                        client.connect(str(path))
                        break
                    except (FileNotFoundError, ConnectionRefusedError):
                        if process.poll() is not None or time.perf_counter() - started > 3:
                            raise
                        time.sleep(0.001)
                with client.makefile("rb") as frames:
                    def timed(method, number=1, params=None):
                        start = time.perf_counter()
                        client.sendall(request(method, number, params))
                        response = json.loads(frames.readline())
                        assert response["id"] == number and "result" in response, response
                        return (time.perf_counter() - start) * 1000

                    timed("daemon.hello")
                    timed("settings.get", 2)
                    launch.append((time.perf_counter() - started) * 1000)
                    if iteration == 4:
                        def descriptors():
                            raw = tool("/usr/sbin/lsof", "-a", "-p", str(process.pid), "-Ff", env=env)
                            return sum(line.startswith("f") and line[1:].isdigit()
                                       for line in raw.splitlines())

                        counts.append(descriptors())
                        for i in range(20):
                            hello.append(timed("daemon.hello", 10 + i))
                            inspection.append(timed("ipa.inspect", 30 + i, {
                                "path": str(root / "fixture-0.ipa"), "ignore_preflight_errors": False,
                            }))
                        for i in range(10):
                            large_inspection.append(timed("ipa.inspect", 50 + i, {
                                "path": str(root / "fixture-200.ipa"), "ignore_preflight_errors": False,
                            }))
                        counts.append(descriptors())
                        cpu = [tool("/bin/ps", "-p", str(process.pid), "-o", "time=", env=env).strip()]
                        time.sleep(0.5)
                        cpu.append(tool("/bin/ps", "-p", str(process.pid), "-o", "time=", env=env).strip())
            disconnected = time.perf_counter()
            assert process.wait(timeout=4) == 0
            idle_exit = time.perf_counter() - disconnected
            assert not path.exists()
    for label, samples in [("launch + hello + settings", launch), ("warm hello", hello),
                           ("small IPA inspection", inspection),
                           ("200 MiB IPA inspection", large_inspection)]:
        print(f"{label} n={len(samples)} p50={statistics.median(samples):.2f} ms "
              f"p95={percentile(samples, .95):.2f} ms")
    print(f"numeric FDs before/after: {counts}; CPU before/after 0.5s idle: {cpu}; "
          f"last idle shutdown: {idle_exit:.3f}s")


def export_measurements(binary, root, env):
    ipa = root / "fixture-200.ipa"
    print(f"large IPA: {ipa.stat().st_size} bytes (200 MiB stored media)")
    for iteration in range(3):
        output = root / f"export-{iteration}.ipa"
        timing = root / f"time-{iteration}"
        params = {
            "ipa_path": str(ipa), "install_on_local_mac": False, "signing_mode": "export_ipa",
            "export_path": str(output), "export_signed": True, "auto_refresh": False,
            "ignore_preflight_errors": False, "dynamic_upload": False, "upload_chunk_mb": 1,
            "recipe": {"enable_file_sharing": False, "remove_device_limitations": False,
                       "support_older_ios": True, "remove_all_plugins": False, "remove_plugins": [],
                       "info_plist_overrides": {}, "info_plist_removals": [], "inject_tweaks": []},
        }
        with daemon(["/usr/bin/time", "-l", "-o", timing, binary, "serve", "--stdio"], env,
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as proc:
            proc.stdin.write(request("job.start", params=params))
            proc.stdin.flush()
            with selectors.DefaultSelector() as selector:
                selector.register(proc.stdout, selectors.EVENT_READ)
                pending = b""
                done = False
                deadline = time.monotonic() + 30
                job_id = None
                while not done:
                    if not selector.select(max(0, deadline - time.monotonic())):
                        raise TimeoutError("job did not emit a terminal notification")
                    chunk = os.read(proc.stdout.fileno(), 65536)
                    assert chunk, "daemon exited before job completion"
                    *lines, pending = (pending + chunk).split(b"\n")
                    for line in lines:
                        event = json.loads(line)
                        if event.get("id") == 1:
                            job_id = event["result"]["job_id"]
                        else:
                            progress = event["params"]
                            if progress["terminal"]:
                                assert progress["stage"] == "completed", progress
                                assert progress["job_id"] == job_id
                                done = True
            assert output.is_file()
            proc.stdin.close()
            assert proc.wait(timeout=3) == 0
        print("\n".join(timing.read_text().splitlines()[:2]))
        output.unlink()
    assert not list(Path(env["TMPDIR"]).iterdir())
    print("temporary directory empty after exports")
    refresh_time = root / "refresh-time"
    tool("/usr/bin/time", "-l", "-o", refresh_time, binary, "refresh", "--force", env=env)
    print("empty refresh")
    print("\n".join(refresh_time.read_text().splitlines()[:2]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("daemon", type=Path)
    parser.add_argument("--swift-baseline", metavar="REV",
                        help="compare the current Swift IPC client against REV using the same daemon")
    parser.add_argument("--swift-samples", type=int, choices=range(1, 11), default=3,
                        help="timed inspections in each of three Swift comparison runs")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="ql-perf-", dir="/private/tmp") as directory:
        root = Path(directory)
        (root / "tmp").mkdir(mode=0o700)
        env = {"HOME": directory, "TMPDIR": str(root / "tmp"), "PATH": "/usr/bin:/bin"}
        if args.swift_baseline:
            swift_inspection_comparison(args.daemon.resolve(), root, args.swift_baseline, args.swift_samples)
        else:
            fixture(root, env)
            socket_measurements(args.daemon.resolve(), root, env)
            export_measurements(args.daemon.resolve(), root, env)
