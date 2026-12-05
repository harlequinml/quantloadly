#!/usr/bin/python3
"""Synthetic stdio peer for the headless AppViewModel test."""

import json
import os
from pathlib import Path
import sys


HOME = Path(os.environ["HOME"])
SETTINGS = {
    "anisette_mode": "auto",
    "remote_servers": [],
    "remote_consent_accepted": False,
    "remote_consent_revision": 0,
    "dynamic_upload": False,
    "upload_chunk_mb": 1,
    "refresh_window_hours": 48,
    "refresh_interval_minutes": 37,
    "auto_refresh_enabled": False,
    "privacy_mode": True,
    "ignore_preflight_errors": False,
    "show_menu_bar_icon": False,
}
REPORT = {
    "bundle_id": "com.example.newest",
    "display_name": "Newest",
    "version": "1",
    "architectures": ["arm64"],
    "has_arm64": True,
    "is_encrypted": False,
    "plugins": [],
    "app_ids_required": 1,
    "warnings": [],
    "errors": [],
}
ERROR = {"code": -32030, "message": "fixture inspection failed"}
FIXED_RESULTS = {
    "daemon.hello": {"protocol": 1, "version": "fixture", "pid": os.getpid(), "transport": "stdio"},
    "settings.get": SETTINGS,
    "devices.list": {"devices": []},
    "accounts.list": {"accounts": []},
    "apps.list": {"apps": []},
    "profile.status": {"schema_version": 1, "profile_version": 1,
                       "published_at": "fixture", "plist_content_type": "application/xml"},
}


def reply(request_id, **result):
    print(json.dumps({"jsonrpc": "2.0", "id": request_id, **result}), flush=True)


if __name__ == "__main__":
    assert sys.argv[1:] == ["serve", "--stdio"]
    slow_request = None
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        with (HOME / "requests").open("a") as recorded:
            recorded.write(method + "\n")
        if method in FIXED_RESULTS:
            reply(request["id"], result=FIXED_RESULTS[method])
            continue
        assert method == "ipa.inspect"
        params = request["params"]
        assert params["ignore_preflight_errors"] is False
        path = Path(params["path"])
        assert path.parent == HOME
        if path.name == "slow.ipa":
            slow_request = request["id"]
            (HOME / "slow-ready").touch()
        elif path.name == "invalid.ipa":
            reply(request["id"], error=ERROR)
        else:
            assert path.name == "newest.ipa"
            reply(request["id"], result=REPORT)
            if slow_request is not None:
                reply(slow_request, error=ERROR)
                slow_request = None
