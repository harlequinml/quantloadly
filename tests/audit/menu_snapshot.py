"""Compare public CLI and helper output with a temporary fixture database."""
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile

from resources import BIN, SANDBOX

with tempfile.TemporaryDirectory(dir="/private/tmp") as tmp:
    home = Path(tmp)
    daemon = home/"quantloadlyd"
    daemon.write_bytes((BIN/"after").read_bytes())
    daemon.chmod(0o700)

    def status(*args):
        return subprocess.check_output(["/usr/bin/sandbox-exec", "-D", f"REAL_HOME={Path.home()}",
                                        "-p", SANDBOX, daemon, "cli", "status", "--json", *args],
                                       env=dict(HOME=tmp, CFFIXED_USER_HOME=tmp, TMPDIR=tmp,
                                                PATH="/usr/bin:/bin"), timeout=20)

    status()
    recipe = json.dumps({"info_plist_overrides": {"CustomValue": "A"*8192}})
    with sqlite3.connect(home/"Library/Application Support/Quantloadly/state.db") as db:
        db.executemany("""INSERT INTO managed_apps
            (id, device_udid, apple_id, team_id, original_bundle_id, signed_bundle_id,
             app_name, ipa_storage_path, recipe_json, signing_mode, profile_expires_at, revision)
            VALUES (?, 'fixture', 'demo@example.org', 'T', ?, ?, 'Demo', ?, ?,
                    'apple_id_sideload','2030-01-01T00:00:00Z','rev')""",
                       [(str(i), f"org.app{i}", f"org.app{i}.T", str(home/"missing"), recipe)
                        for i in range(100)])
    full = status()
    compact = status("--menu")
    expected = json.loads(full)
    assert len(expected["managed_apps"]) == 100
    for app in expected["managed_apps"]:
        assert app["recipe_json"] == recipe
        app["recipe_json"] = ""
    assert expected == json.loads(compact)
    print("Full and compact bytes", len(full), len(compact))
