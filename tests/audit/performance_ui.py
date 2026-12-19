"""Run an optimized Swift probe against an isolated daemon, then a latency fixture."""
from pathlib import Path
import shutil
from statistics import median
import subprocess
import sys
import tempfile


def benchmark(probe, daemon):
    with tempfile.TemporaryDirectory(dir="/private/tmp") as tmp:
        root = Path(tmp)
        home = root/"home"
        home.mkdir()
        shutil.copyfile(probe, root/"probe")
        shutil.copyfile(daemon, root/"quantloadlyd")
        shutil.copyfile(Path(__file__).with_name("mock_viewmodel_daemon.py"), root/"mock_viewmodel_daemon.py")
        for file in ("probe", "quantloadlyd"):
            (root/file).chmod(0o700)
        sandbox = r'''(version 1) (allow default)
          (deny file-read* file-write* (subpath (param "REAL_HOME")))
          (deny mach-lookup (global-name-regex #"^com\.apple\.cfprefsd"))
          (deny network*)'''
        output = subprocess.check_output(
            ["/usr/bin/sandbox-exec", "-D", f"REAL_HOME={Path.home()}", "-p", sandbox, root/"probe"],
            env=dict(HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=str(home), PATH="/usr/bin:/bin"),
            text=True, timeout=60)
        result = {}
        for line in output.splitlines():
            name, value = line.split()
            result.setdefault(name, []).append(int(value))
        assert len(result["logs"]) == len(result["sync"]) == 11
        return {key: median(values)/1e6 for key, values in result.items()}


if __name__ == "__main__":
    probe, daemon = sys.argv[1:]
    print("real", benchmark(probe, daemon))
    print("simulated", benchmark(probe, Path(__file__).with_name("performance_peer.py")))
