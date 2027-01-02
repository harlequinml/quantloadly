#!/usr/bin/env python3
"""Test a built .app and optional local release artifacts without launching AppKit."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import pwd
import re
import shutil
import signal
import sqlite3
import struct
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET
from zipfile import ZipFile
import zlib


def run(arguments, *, env=None, timeout=20, input_text=None):
    with subprocess.Popen(
        [str(arg) for arg in arguments],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        stdin=subprocess.PIPE if input_text is not None else None,
        text=True,
        start_new_session=True,
    ) as process:
        try:
            output, error = process.communicate(input_text, timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.communicate()
            raise
        if process.returncode:
            raise AssertionError(f"{arguments[0]} returned {process.returncode}\n{output}{error}")
        return output


REPO = Path(__file__).resolve().parents[2]


def project_version():
    cargo = (REPO / "Cargo.toml").read_text()
    workspace = cargo.split("[workspace.package]", 1)[1].split("\n[", 1)[0]
    return re.search(r'^version = "([^"]+)"$', workspace, re.MULTILINE).group(1)


class BundleSmoke(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = OPTIONS.app.resolve()
        cls.contents = cls.app / "Contents"
        cls.daemon = cls.contents / "MacOS/quantloadlyd"
        cls.helper = cls.contents / "Helpers/QuantloadlyDaemon.app"

    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="ql-bundle-", dir="/private/tmp")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.home = self.make_home("parent")
        self.env = {
            "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
            "HOME": str(self.home),
            "CFFIXED_USER_HOME": str(self.home),
            "TMPDIR": str(self.home / "tmp"),
            "CLANG_MODULE_CACHE_PATH": str(self.root / "module-cache"),
        }

    def make_home(self, name):
        home = self.root / name
        home.mkdir(mode=0o700)
        (home / "tmp").mkdir(mode=0o700)
        return home

    def invoke_probe(self, home):
        probe = self.root / "probe"
        sources = sorted(OPTIONS.ipc_source.glob("*.swift"))
        probe_source = Path(__file__).with_name("BundledDaemonProbe.swift")
        run(
            ["/usr/bin/swiftc", "-swift-version", "6", "-parse-as-library",
             *sources, probe_source, "-o", probe],
            env=self.env,
            timeout=90,
        )
        for operation in ["write", "read"]:
            result = run([probe, self.daemon, home, operation, "6"], env=self.env)
            self.assertIn(f"protocol=1 transport=stdio version={OPTIONS.version}", result)
        state = home / "Library/Application Support/Quantloadly/state.db"
        self.assertEqual(state.stat().st_mode & 0o777, 0o600)
        with sqlite3.connect(f"file:{state}?mode=ro", uri=True) as connection:
            self.assertEqual(connection.execute("PRAGMA quick_check").fetchone(), ("ok",))
            self.assertEqual(connection.execute(
                "SELECT json_extract(value_json, '$.refresh_window_hours') "
                "FROM settings WHERE key = 'app_settings'"
            ).fetchone(), (6,))

    def test_inherited_environment_and_settings_after_restart(self):
        self.invoke_probe(self.home)

    def test_explicit_environment_remains_supported(self):
        explicit = self.make_home("explicit")
        self.invoke_probe(explicit)
        self.assertFalse((self.home / "Library/Application Support/Quantloadly").exists())

    def invoke_view_model_probe(self, scenario, expected_requests):
        project = Path(__file__).resolve().parents[2] / "macos/Quantloadly"
        sources = project / "Sources"
        probe = self.root / "view-model-probe"
        run(
            ["/usr/bin/swiftc", "-swift-version", "6", "-parse-as-library",
             *(sources / "IPCClient").glob("*.swift"), *(sources / "Models").glob("AppViewModel*.swift"),
             Path(__file__).with_name("ViewModelProbe.swift"), "-o", probe],
            env=self.env,
            timeout=90,
        )
        mock = self.root / "quantloadlyd"
        shutil.copyfile(Path(__file__).with_name("mock_viewmodel_daemon.py"), mock)
        mock.chmod(0o700)
        # Foundation can resolve the login account's home even with HOME set.
        # Block access to that home, host preferences, notifications and network.
        sandbox = r"""(version 1) (allow default)
          (deny file-read* file-write* (subpath (param "REAL_HOME")))
          (deny mach-lookup (global-name-regex #"^com\.apple\.cfprefsd"))
          (deny mach-lookup (global-name-regex #"^com\.apple\.(distnoted|distributed_notifications)"))
          (deny network*)"""
        real_home = pwd.getpwuid(os.getuid()).pw_dir
        run(["/usr/bin/sandbox-exec", "-D", f"REAL_HOME={real_home}", "-p", sandbox, probe, scenario],
            env=self.env)
        actual = (self.home / "requests").read_text().splitlines()
        expected = [
            "daemon.hello", "settings.get", "devices.list", "accounts.list", "apps.list",
            "profile.status", *expected_requests,
        ]
        # Each group of four independent reads can arrive in any order.
        for index, method in enumerate(expected):
            if method == "settings.get":
                group = slice(index + 1, index + 5)
                self.assertCountEqual(actual[group], expected[group])
                actual[group] = expected[group]
        self.assertEqual(actual, expected)

    def test_view_model_drops_stale_inspection_and_recovers(self):
        self.invoke_view_model_probe("inspection", ["ipa.inspect"] * 4 + ["anisette.reset", "ipa.inspect", "ipa.inspect"])

    def test_view_model_reports_a_finished_installation(self):
        self.invoke_view_model_probe("job-outcome", [
            "ipa.inspect", "job.start", "settings.get", "devices.list", "accounts.list",
            "apps.list", "profile.status", "ipa.inspect",
        ])

    def test_view_model_log_privacy_follows_history_changes(self):
        self.invoke_view_model_probe("log-privacy", [])

    def test_view_model_recovers_the_job_after_reopening(self):
        self.invoke_view_model_probe("job-recovery", [
            "refresh.now", "daemon.hello", "settings.get", "devices.list", "accounts.list",
            "apps.list", "profile.status", "daemon.hello", "job.status",
        ])

    def test_view_model_preserves_certificate_failure_after_reopening(self):
        self.invoke_view_model_probe("job-failure", [
            "refresh.now", "daemon.hello", "settings.get", "devices.list", "accounts.list",
            "apps.list", "profile.status", "daemon.hello", "job.status",
        ])

    def test_demo_rpc_is_absent_from_the_bundle(self):
        request = {"jsonrpc": "2.0", "id": 1, "method": "spike.streamDemo"}
        response = json.loads(run(
            [self.daemon, "serve", "--stdio"], env=self.env, input_text=json.dumps(request) + "\n",
        ))
        self.assertEqual(response["error"]["code"], -32601)

    def test_refresh_subprocess_reports_exit_status_and_timeout(self):
        runner = REPO / "macos/Quantloadly/DaemonSources/SubprocessRunner.swift"
        source = Path(__file__).with_name("SubprocessRunnerProbe.swift")
        probe = self.root / "subprocess-probe"
        run(["/usr/bin/swiftc", "-swift-version", "6", runner, source, "-o", probe], env=self.env, timeout=90)
        run([probe], env=self.env)

    def test_refresh_reports_to_the_helper_as_json(self):
        output = run([self.daemon, "refresh", "--force", "--json"], env=self.env)
        self.assertEqual(json.loads(output), {"refreshed": 0, "failed": 0, "skipped": 0, "apps": []})

    def test_notifications_of_the_helper_show_the_app(self):
        info = plistlib.loads((self.helper / "Contents/Info.plist").read_bytes())
        self.assertEqual(info["CFBundleDisplayName"], "Quantloadly")
        self.assertTrue((self.helper / "Contents/Resources" / (info["CFBundleIconFile"] + ".icns")).is_file())

    def test_view_model_sms_sign_in_requires_consent_and_recovers_after_expiry(self):
        self.invoke_view_model_probe("authentication", [
            "settings.set", "accounts.login", "accounts.requestSms2fa",
            "accounts.submit2fa", "accounts.submit2fa", "accounts.cancel2fa",
            "accounts.login", "accounts.submit2fa", "settings.get", "devices.list",
            "accounts.list", "apps.list", "profile.status",
        ])

    def test_bundled_cli_inspects_synthetic_ipa(self):
        source = self.root / "main.c"
        source.write_text("int main(void) { return 0; }\n")
        executable = self.root / "Fixture"
        run(["/usr/bin/clang", "-arch", "arm64", source, "-o", executable], env=self.env, timeout=60)
        archive = self.root / "fixture.ipa"
        with ZipFile(archive, "w") as ipa:
            ipa.writestr("Payload/Fixture.app/Info.plist", plistlib.dumps({
                "CFBundleIdentifier": "com.example.clifixture",
                "CFBundleExecutable": "Fixture",
                "CFBundleName": "CLI Fixture",
                "CFBundleShortVersionString": "1.2.3",
            }))
            ipa.write(executable, "Payload/Fixture.app/Fixture")

        report = json.loads(run([self.daemon, "cli", "inspect", archive], env=self.env))
        self.assertEqual(report["bundle_id"], "com.example.clifixture")
        self.assertEqual(report["version"], "1.2.3")
        self.assertEqual(report["architectures"], ["arm64"])
        self.assertFalse(report["is_encrypted"])
        self.assertEqual(report["errors"], [])

    def test_russian_strings_are_packaged_in_the_app_and_helper(self):
        for bundle in (self.contents, self.helper / "Contents"):
            path = bundle / "Resources/ru.lproj/Localizable.strings"
            strings = json.loads(run(["/usr/bin/plutil", "-convert", "json", "-o", "-", path], env=self.env))
            self.assertEqual(strings["needs_reauth"], "Войдите повторно")
            self.assertEqual(strings["Revoke Certificate"], "Отозвать сертификат")
            self.assertEqual(strings["Update"], "Обновить")
            self.assertEqual(strings["Refresh all now"], "Обновить все сейчас")

    def test_packaged_third_party_notices(self):
        text = (self.contents / "Resources/ThirdPartyNotices.txt").read_text()
        for dependency in ("apple-codesign", "rcgen", "option-ext", "ring"):
            self.assertIn(f"https://static.crates.io/crates/{dependency}/", text)
        self.assertNotIn(str(REPO), text)

    def test_bundle_metadata_and_nested_signatures(self):
        apps = [(self.app, "com.quantloadly.app", "Quantloadly"),
                (self.helper, "com.quantloadly.app.daemon", "QuantloadlyDaemon")]
        for app, identifier, executable in apps:
            with self.subTest(identifier=identifier):
                with (app / "Contents/Info.plist").open("rb") as stream:
                    info = plistlib.load(stream)
                self.assertTrue(info["NSLocalNetworkUsageDescription"].strip())
                self.assertEqual(info["CFBundleIdentifier"], identifier)
                self.assertEqual(info["CFBundleExecutable"], executable)
                self.assertEqual(info["CFBundleShortVersionString"], OPTIONS.version)
                self.assertEqual(info["CFBundleVersion"], OPTIONS.build_number)
                self.assertEqual(info["LSMinimumSystemVersion"], "14.0")
        for binary in [self.contents / "MacOS/Quantloadly", self.daemon,
                       self.helper / "Contents/MacOS/QuantloadlyDaemon"]:
            self.assertEqual(run(["/usr/bin/lipo", "-archs", binary], env=self.env).strip(), "arm64")
            run(["/usr/bin/codesign", "--verify", "--strict", binary], env=self.env)
        run(["/usr/bin/codesign", "--verify", "--deep", "--strict", self.app], env=self.env)
        for filename in ["LICENSE", "THIRD_PARTY_LICENSES.md"]:
            self.assertTrue((self.contents / "Resources" / filename).is_file())

    def test_launch_agents_point_to_bundled_binaries_and_private_socket(self):
        agents = self.contents / "Library/LaunchAgents"
        agent_label = "com.quantloadly.app.agent"
        helper_label = "com.quantloadly.app.helper"
        with (agents / f"{agent_label}.plist").open("rb") as stream:
            agent = plistlib.load(stream)
        with (agents / f"{helper_label}.plist").open("rb") as stream:
            helper = plistlib.load(stream)
        for data, label, executable in [
            (agent, agent_label, self.daemon),
            (helper, helper_label, self.helper / "Contents/MacOS/QuantloadlyDaemon"),
        ]:
            with self.subTest(label=label):
                self.assertEqual(data["Label"], label)
                self.assertEqual(self.app / data["BundleProgram"], executable)
                self.assertTrue(executable.is_file())
                self.assertIn("com.quantloadly.app", data["AssociatedBundleIdentifiers"])

        program, command, activation, socket_name, *_ = agent["ProgramArguments"]
        self.assertEqual((program, command, activation), (agent["BundleProgram"], "serve", "--launchd-socket"))
        socket = agent["Sockets"][socket_name]
        self.assertEqual(socket["SecureSocketWithKey"], "QUANTLOADLY_LAUNCHD_SOCKET")
        self.assertEqual(socket["SockPathMode"], 0o600)
        self.assertFalse(agent["RunAtLoad"])
        # launchd must not kill the daemon while it still records how its jobs ended.
        server = (REPO / "crates/ql-ipc/src/lib.rs").read_text()
        shutdown = re.search(r"SHUTDOWN_TIMEOUT: Duration = Duration::from_secs\((\d+)\)", server)
        self.assertGreater(agent["ExitTimeOut"], int(shutdown.group(1)))
        self.assertTrue(helper["RunAtLoad"])
        self.assertFalse(helper["KeepAlive"]["SuccessfulExit"])

    def test_release_version_consistency(self):
        version = project_version()
        xcode = (REPO / "macos/Quantloadly/project.yml").read_text()
        self.assertEqual(re.search(r'^    MARKETING_VERSION: "([^"]+)"$', xcode, re.MULTILINE).group(1), version)
        self.assertIn(f"Version `{version}`", (REPO / "README.md").read_text())
        notes = (REPO / f"docs/release-notes/v{version}.md").read_text()
        self.assertTrue(notes.startswith(f"# Quantloadly v{version}\n"))

    def test_local_dmg_and_pkg(self):
        if not OPTIONS.dmg or not OPTIONS.pkg:
            self.skipTest("DMG and PKG are optional for Debug builds")
        run(["/usr/bin/hdiutil", "verify", OPTIONS.dmg.resolve()], env=self.env, timeout=60)
        mountpoint = self.root / "volume"
        mountpoint.mkdir()
        run(["/usr/bin/hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen",
             "-mountpoint", mountpoint, OPTIONS.dmg.resolve()], env=self.env, timeout=60)
        try:
            self.assertEqual((mountpoint / "Applications").readlink(), Path("/Applications"))
            self.verify_artifact_app(mountpoint / "Quantloadly.app")
        finally:
            run(["/usr/bin/hdiutil", "detach", mountpoint], env=self.env, timeout=60)

        pkg_path = OPTIONS.pkg.resolve()
        self.verify_pkg_xar_toc(pkg_path)
        expanded = self.root / "expanded"
        run(["/usr/sbin/pkgutil", "--expand-full", pkg_path, expanded],
            env=self.env, timeout=60)
        package = ET.parse(expanded / "PackageInfo").getroot()
        self.assertEqual(package.attrib["identifier"], "com.quantloadly.app")
        self.assertEqual(package.attrib["version"], OPTIONS.version)
        self.assertEqual(package.attrib["install-location"], "/Applications")
        self.verify_artifact_app(expanded / "Payload/Quantloadly.app")

    def verify_pkg_xar_toc(self, pkg_path):
        raw = pkg_path.read_bytes()
        magic, hdr_size, _, toc_comp_len, toc_uncomp_len, cksum_alg = struct.unpack(">4sHHQQI", raw[:28])
        self.assertEqual(magic, b"xar!")
        self.assertEqual(hdr_size, 28)
        self.assertIn(cksum_alg, (1, 2, 3))
        toc_comp = raw[hdr_size:hdr_size + toc_comp_len]
        heap = raw[hdr_size + toc_comp_len:]
        toc_xml = zlib.decompress(toc_comp)
        self.assertEqual(len(toc_xml), toc_uncomp_len)

        root = ET.fromstring(toc_xml)
        toc = root.find("toc")
        self.assertIsNotNone(toc)
        cksum_el = toc.find("checksum")
        self.assertIsNotNone(cksum_el)
        ck_offset = int(cksum_el.findtext("offset"))
        ck_size = int(cksum_el.findtext("size"))
        ck_style = cksum_el.attrib.get("style", "").lower()
        hasher = {"sha1": hashlib.sha1, "sha256": hashlib.sha256, "sha512": hashlib.sha512}[ck_style]
        self.assertEqual(heap[ck_offset:ck_offset + ck_size], hasher(toc_comp).digest())

        for file_el in toc.findall(".//file"):
            uid_el = file_el.find("uid")
            if uid_el is not None:
                self.assertEqual(uid_el.text, "0")
            user_el = file_el.find("user")
            if user_el is not None:
                self.assertEqual(user_el.text, "root")
            gid_el = file_el.find("gid")
            if gid_el is not None:
                self.assertEqual(gid_el.text, "0")
            group_el = file_el.find("group")
            if group_el is not None:
                self.assertEqual(group_el.text, "wheel")
            self.assertIsNone(file_el.find("inode"))
            self.assertIsNone(file_el.find("deviceno"))

        toc_text = toc_xml.decode("utf-8")
        pw = pwd.getpwuid(os.getuid())
        self.assertNotIn(pw.pw_dir, toc_text)
        if pw.pw_name and pw.pw_name != "root":
            self.assertNotIn(pw.pw_name, toc_text)

    def verify_artifact_app(self, app):
        run(["/usr/bin/codesign", "--verify", "--deep", "--strict", app], env=self.env)
        for relative in ["Contents/MacOS/Quantloadly", "Contents/MacOS/quantloadlyd",
                         "Contents/Helpers/QuantloadlyDaemon.app/Contents/MacOS/QuantloadlyDaemon"]:
            self.assertEqual((app / relative).read_bytes(), (self.app / relative).read_bytes())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--version", default=project_version())
    parser.add_argument("--build-number", default=os.environ.get("QL_BUILD_NUMBER", "1"))
    parser.add_argument("--dmg", type=Path)
    parser.add_argument("--pkg", type=Path)
    parser.add_argument("--ipc-source", type=Path, default=Path(__file__).resolve().parents[2]
                        / "macos/Quantloadly/Sources/IPCClient")
    OPTIONS, tests = parser.parse_known_args()
    if (OPTIONS.dmg is None) != (OPTIONS.pkg is None):
        parser.error("--dmg and --pkg must be supplied together")
    unittest.main(argv=[__file__, "-v", *tests])
