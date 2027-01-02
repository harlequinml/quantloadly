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
    "refresh_window_hours": 36,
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
PHONES = [
    {"id": 7, "display": "Fixture primary", "push_mode": "sms"},
    {"id": 9, "display": "Fixture alternate", "push_mode": "sms"},
]
CHALLENGE = {
    "status": "needs_2fa", "session_id": "fixture-session", "method": "sms",
    "trusted_phones": PHONES, "selected_phone_id": 7,
}
ACCOUNT = {"apple_id": "fixture@example.invalid", "is_paid": False, "anisette_origin": "remote"}
FIXED_RESULTS = {
    "daemon.hello": {"protocol": 1, "version": "fixture", "pid": os.getpid(), "transport": "stdio",
                     "supports_sign_in_limits": True},
    "settings.get": SETTINGS,
    "devices.list": {"devices": []},
    "accounts.list": {"accounts": []},
    "apps.list": {"apps": []},
    "profile.status": {"schema_version": 1, "profile_version": 1,
                       "published_at": "fixture", "plist_content_type": "application/xml"},
}


def reply(request_id, **result):
    print(json.dumps({"jsonrpc": "2.0", "id": request_id, **result}), flush=True)


def auth_error(code, message, *, retryable):
    return {"code": -32001, "message": message, "data": {
        "code": code, "message": message, "retryable": retryable,
    }}


if __name__ == "__main__":
    assert sys.argv[1:] == ["serve", "--stdio"]
    slow_request = None
    login_attempt = 0
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        with (HOME / "requests").open("a") as recorded:
            recorded.write(method + "\n")
        if method in FIXED_RESULTS:
            reply(request["id"], result=FIXED_RESULTS[method])
            continue
        params = request["params"]
        if method in {"refresh.now", "job.status"}:
            saved = (HOME / "pending-job").read_text()
            certificate_failure = (HOME / "certificate-failure").exists()
            failure = {"job_id": saved, "stage": "failed", "percent": 0, "terminal": True,
                       "error_code": "APPLE_DEVELOPMENT_CERTIFICATE_UNAVAILABLE",
                       "installation_started": False, "message": "Fixture certificate unavailable"}
            if method == "refresh.now":
                assert params["client_job_id"] == saved
                if certificate_failure:
                    for progress in ({"job_id": saved, "stage": "authenticating", "percent": 45,
                                      "terminal": False, "message": "Checking development certificate"}, failure):
                        print(json.dumps({"jsonrpc": "2.0", "method": "job.progress", "params": progress}), flush=True)
                reply(request["id"], result={"started": True, "job_id": saved, "due_count": 1})
            else:
                assert params["job_id"] == saved
                reply(request["id"], result=failure if certificate_failure else {
                    "job_id": saved, "stage": "interrupted", "percent": 0,
                    "message": "Fixture job interrupted", "terminal": True,
                })
            continue
        if method == "job.start":
            assert params["target_udid"] == "fixture" and params["signing_mode"] == "normal_install"
            job = params["client_job_id"]
            assert (HOME / "pending-job").read_text() == job
            # The daemon can report progress before it answers the request.
            for stage, percent, message in (("uploading", 40, "Fixture upload"),
                                            ("completed", 100, "Installation complete")):
                progress = {"job_id": job, "stage": stage, "percent": percent, "message": message,
                            "terminal": stage == "completed"}
                print(json.dumps({"jsonrpc": "2.0", "method": "job.progress", "params": progress}), flush=True)
            reply(request["id"], result={"job_id": job})
            continue
        if method == "settings.set":
            assert "refresh_interval_minutes" not in params
            assert params["refresh_window_hours"] == 36
            assert params["remote_consent_accepted"] is True
            assert params["remote_consent_revision"] == 2
            SETTINGS.update(params)
            reply(request["id"], result={})
            continue
        if method == "accounts.login":
            assert SETTINGS["remote_consent_accepted"] is True
            assert params == {
                "apple_id": "fixture@example.invalid", "password": "fixture",
                "prefer_sms": True,
            }
            login_attempt += 1
            assert login_attempt in (1, 2)
            session_id = "fixture-session" if login_attempt == 1 else "fixture-session-2"
            reply(request["id"], result={**CHALLENGE, "session_id": session_id})
            continue
        if method == "accounts.requestSms2fa":
            assert params == {"session_id": "fixture-session", "phone_id": 9}
            reply(request["id"], result={**CHALLENGE, "selected_phone_id": 9})
            continue
        if method == "accounts.submit2fa":
            if login_attempt == 2:
                assert params == {"session_id": "fixture-session-2", "code": "123456"}
                FIXED_RESULTS["accounts.list"]["accounts"] = [ACCOUNT]
                reply(request["id"], result={"status": "authenticated", "account": ACCOUNT})
                continue
            assert params["session_id"] == "fixture-session"
            code = params["code"]
            assert code in ("000000", "123456")
            error = (auth_error("APPLE_TWO_FACTOR_FAILED", "Incorrect fixture code", retryable=True)
                     if code == "000000"
                     else auth_error("APPLE_SESSION_EXPIRED", "Fixture challenge expired", retryable=False))
            reply(request["id"], error=error)
            continue
        if method == "accounts.cancel2fa":
            assert params == {"session_id": "fixture-session"}
            reply(request["id"], result={})
            (HOME / "challenge-cancelled").touch()
            continue
        if method == "anisette.reset":
            reply(request["id"], error=ERROR)
            continue
        assert method == "ipa.inspect"
        assert params["ignore_preflight_errors"] is False
        path = Path(params["path"])
        assert path.parent == HOME
        if path.name == "slow.ipa":
            slow_request = request["id"]
            (HOME / "slow-ready").touch()
        elif path.name == "different.ipa":
            reply(request["id"], result=dict(REPORT, bundle_id="com.other"))
        elif path.name == "invalid.ipa":
            reply(request["id"], error=ERROR)
        else:
            assert path.name == "newest.ipa"
            reply(request["id"], result=REPORT)
            if slow_request is not None:
                reply(slow_request, error=ERROR)
                slow_request = None
