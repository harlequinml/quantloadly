"""Exercise a disposable launchd socket twice with a private database and label."""
import json
import os
from pathlib import Path
import plistlib
import shutil
import socket
import subprocess
import tempfile
import time
import uuid


def launchctl(*args):
    return subprocess.run(["/bin/launchctl", *args], text=True, capture_output=True, timeout=15)


def hello(path):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(15)
        client.connect(path)
        client.sendall(b'{"jsonrpc":"2.0","id":1,"method":"daemon.hello"}\n')
        return json.loads(client.makefile("rb").readline())["result"]["pid"]


def main():
    domain = f"gui/{os.getuid()}"
    suffix = uuid.uuid4().hex
    key = "QL_AUDIT_" + suffix
    label = "com.quantloadly.test." + suffix
    root = Path(__file__).resolve().parents[2]
    with tempfile.TemporaryDirectory(dir="/private/tmp") as scratch:
        home = Path(scratch)
        binary = shutil.copy2(root / "target/debug/quantloadlyd", home)
        plist = plistlib.loads((root / "macos/Quantloadly/Resources/com.quantloadly.app.agent.plist").read_bytes())
        plist.pop("BundleProgram")
        plist.pop("AssociatedBundleIdentifiers")
        plist.update(Label=label, Program=str(binary), EnvironmentVariables={"HOME": scratch},
                     StandardErrorPath=str(home / "stderr"), ThrottleInterval=1)
        plist["ProgramArguments"][0] = str(binary)
        plist["ProgramArguments"][-1] = "2"
        plist["Sockets"]["QuantloadlyIPC"]["SecureSocketWithKey"] = key
        path = home / "test.plist"
        path.write_bytes(plistlib.dumps(plist))
        loaded = launchctl("bootstrap", domain, str(path))
        if loaded.returncode:
            raise RuntimeError(loaded.stderr)
        try:
            address = launchctl("getenv", key).stdout.strip()
            if not address:
                raise RuntimeError("SecureSocketWithKey missing from launchctl getenv")
            first = hello(address)
            for _ in range(40):
                if "state = not running" in launchctl("print", domain + "/" + label).stdout:
                    break
                time.sleep(0.25)
            second = hello(address)
            assert first != second, "daemon did not exit and reactivate"
            assert (home / "Library/Application Support/Quantloadly/state.db").exists()
            print("PASS: two daemon processes, same private launchd socket")
        finally:
            result = launchctl("bootout", domain + "/" + label)
            if result.returncode:
                raise RuntimeError(result.stderr)


if __name__ == "__main__":
    main()
