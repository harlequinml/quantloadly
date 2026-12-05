#!/usr/bin/env python3
"""Test a built .app and optional local release artifacts without launching AppKit."""

import argparse
import os
from pathlib import Path
import plistlib
import pwd
import re
import shutil
import signal
import sqlite3
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET


def run(arguments, *, env=None, timeout=20):
    with subprocess.Popen(
        [str(arg) for arg in arguments],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    ) as process:
        try:
            output, error = process.communicate(timeout=timeout)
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
        sources = sorted(OPTIONS.ipc_source.glob("IPC*.swift"))
        probe_source = Path(__file__).with_name("BundledDaemonProbe.swift")
        run(
            ["/usr/bin/swiftc", "-swift-version", "6", "-parse-as-library",
             *sources, probe_source, "-o", probe],
            env=self.env,
            timeout=90,
        )
        for operation in ["write", "read"]:
            result = run([probe, self.daemon, home, operation, "37"], env=self.env)
            self.assertIn(f"protocol=1 transport=stdio version={OPTIONS.version}", result)
        state = home / "Library/Application Support/Quantloadly/state.db"
        self.assertEqual(state.stat().st_mode & 0o777, 0o600)
        with sqlite3.connect(f"file:{state}?mode=ro", uri=True) as connection:
            self.assertEqual(connection.execute("PRAGMA quick_check").fetchone(), ("ok",))
            self.assertEqual(connection.execute(
                "SELECT json_extract(value_json, '$.refresh_interval_minutes') "
                "FROM settings WHERE key = 'app_settings'"
            ).fetchone(), (37,))

    def test_inherited_environment_and_settings_after_restart(self):
        self.invoke_probe(self.home)

    def test_explicit_environment_remains_supported(self):
        explicit = self.make_home("explicit")
        self.invoke_probe(explicit)
        self.assertFalse((self.home / "Library/Application Support/Quantloadly").exists())

    def test_view_model_drops_stale_inspection_and_recovers(self):
        project = Path(__file__).resolve().parents[2] / "macos/Quantloadly"
        sources = project / "Sources"
        probe = self.root / "view-model-probe"
        run(
            ["/usr/bin/swiftc", "-swift-version", "6", "-parse-as-library",
             *(sources / "IPCClient").glob("IPC*.swift"), *(sources / "Models").glob("AppViewModel*.swift"),
             Path(__file__).with_name("ViewModelProbe.swift"), "-o", probe],
            env=self.env,
            timeout=90,
        )
        mock = self.root / "quantloadlyd"
        shutil.copyfile(Path(__file__).with_name("mock_viewmodel_daemon.py"), mock)
        mock.chmod(0o700)
        # Foundation can resolve the login account's home even with HOME set.
        # Block that home, host preferences and network in this headless probe.
        sandbox = r"""(version 1) (allow default)
          (deny file-read* file-write* (subpath (param "REAL_HOME")))
          (deny mach-lookup (global-name-regex #"^com\.apple\.cfprefsd"))
          (deny network*)"""
        real_home = pwd.getpwuid(os.getuid()).pw_dir
        run(["/usr/bin/sandbox-exec", "-D", f"REAL_HOME={real_home}", "-p", sandbox, probe],
            env=self.env)
        self.assertEqual((self.home / "requests").read_text().splitlines(), [
            "daemon.hello", "settings.get", "devices.list", "accounts.list", "apps.list",
            "profile.status", "ipa.inspect", "ipa.inspect", "ipa.inspect", "ipa.inspect",
        ])

    def test_bundle_metadata_and_nested_signatures(self):
        apps = [(self.app, "com.quantloadly.app", "Quantloadly"),
                (self.helper, "com.quantloadly.app.daemon", "QuantloadlyDaemon")]
        for app, identifier, executable in apps:
            with self.subTest(identifier=identifier):
                with (app / "Contents/Info.plist").open("rb") as stream:
                    info = plistlib.load(stream)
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
        with (self.contents / "Library/LaunchAgents/com.quantloadly.app.agent.plist").open("rb") as stream:
            agent = plistlib.load(stream)
        self.assertEqual(agent["Label"], "com.quantloadly.app.agent")
        self.assertEqual(agent["BundleProgram"], "Contents/MacOS/quantloadlyd")
        for filename in ["LICENSE", "THIRD_PARTY_LICENSES.md"]:
            self.assertTrue((self.contents / "Resources" / filename).is_file())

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

        expanded = self.root / "expanded"
        run(["/usr/sbin/pkgutil", "--expand-full", OPTIONS.pkg.resolve(), expanded],
            env=self.env, timeout=60)
        package = ET.parse(expanded / "PackageInfo").getroot()
        self.assertEqual(package.attrib["identifier"], "com.quantloadly.app")
        self.assertEqual(package.attrib["version"], OPTIONS.version)
        self.assertEqual(package.attrib["install-location"], "/Applications")
        self.verify_artifact_app(expanded / "Payload/Quantloadly.app")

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
    unittest.main(argv=[__file__, "-v", *tests])
