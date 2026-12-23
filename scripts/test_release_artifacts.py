"""Offline tests for the CI-to-draft guard and GitHub request boundaries."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import io
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch
import urllib.error
import zipfile

spec = importlib.util.spec_from_file_location("stage_release", Path(__file__).with_name("stage-release.py"))
stage_release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stage_release)
TAG = "v0.1.0-alpha.1"
REV = "1" * 40


class ReleaseMetadataTest(unittest.TestCase):
    def test_validation_is_independent_of_windows_default_encoding(self):
        script = Path(__file__).with_name("check-release.py")
        read_text = Path.read_text

        def windows_default(path, encoding=None, *args, **kwargs):
            return read_text(path, encoding or "cp1252", *args, **kwargs)

        with patch.object(Path, "read_text", windows_default):
            with patch.object(sys, "argv", [str(script), "--release", "--tag", TAG, "--print-version"]):
                with patch("sys.stdout", new_callable=io.StringIO) as stdout:
                    runpy.run_path(str(script), run_name="__main__")
        self.assertEqual(stdout.getvalue().strip(), TAG[1:])


class PackageTest(unittest.TestCase):
    NOTES = {"LICENSE", "THIRD_PARTY_NOTICES.md", "PRIVACY.md", "CHANGELOG.md"}

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(scratch.name)
        Path("target/release").mkdir(parents=True)
        Path("scripts").mkdir()
        # As checked out with LF; the ZIP needs CRLF anyway.
        Path("scripts/device-report.cmd").write_bytes(b"@echo off\npause\r\n")
        for name in self.NOTES:
            Path(name).write_text(name)

    def package(self, platform, binaries):
        for name in binaries:
            path = Path("target/release", name)
            path.write_text(name)
            path.chmod(0o755)
        script = Path(__file__).resolve().with_name("package-ci-build.py")
        with patch.object(sys, "argv", [str(script), platform, TAG[1:], REV]):
            runpy.run_path(str(script), run_name="__main__")
        return zipfile.ZipFile(next(Path("target/ci-artifact").glob("*.zip")))

    def test_windows_zip_has_the_report_tool_next_to_the_app(self):
        binaries = {"velocal-trainer-app.exe", "velocal-trainer.exe"}
        with self.package("windows-x64", binaries) as archive:
            self.assertEqual(set(archive.namelist()), binaries | {"device-report.cmd"} | self.NOTES)
            self.assertEqual(archive.read("device-report.cmd"), b"@echo off\r\npause\r\n")

    def test_linux_zip_has_an_executable_report_tool(self):
        binaries = {"velocal-trainer-app", "velocal-trainer"}
        with self.package("linux-x64", binaries) as archive:
            self.assertEqual(set(archive.namelist()), binaries | self.NOTES)
            if os.name == "posix":
                for name in binaries:
                    self.assertTrue(archive.getinfo(name).external_attr >> 16 & 0o100, name)

    def test_a_missing_report_tool_fails(self):
        for platform, app in (("windows-x64", "velocal-trainer-app.exe"), ("linux-x64", "velocal-trainer-app")):
            with self.subTest(platform), tempfile.TemporaryDirectory() as empty:
                with self.assertRaises(FileNotFoundError):
                    self.package(platform, {app})
                Path("target/ci-artifact").rename(Path(empty, "used"))


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.directory = Path(scratch.name)
        prefix = f"Velocal-Ride-{TAG[1:]}-{REV[:12]}"
        self.files = {
            f"{prefix}-macos-arm64-test.zip": b"app",
            f"{prefix}-source.tar.gz": b"source",
            f"{prefix}.cdx.json": b"sbom",
            "BUILD.txt": f"Velocal Ride {TAG[1:]} · private test build\nGit revision {REV}\nArchitecture arm64\n".encode(),
        }
        for name, value in self.files.items():
            (self.directory / name).write_bytes(value)
        (self.directory / "SHA256SUMS").write_text(
            "".join(f"{hashlib.sha256(value).hexdigest()}  {name}\n" for name, value in self.files.items())
        )

    def test_hash_and_revision_are_required(self):
        self.assertEqual(len(stage_release.verify_artifact(self.directory, TAG, REV)), 5)
        with self.assertRaises(SystemExit):
            stage_release.verify_artifact(self.directory, TAG, "1" * 39 + "2")
        (self.directory / "BUILD.txt").write_text("changed")
        with self.assertRaises(SystemExit):
            stage_release.verify_artifact(self.directory, TAG, REV)

    def test_rejects_unexpected_extra_files(self):
        (self.directory / "unexpected.txt").write_text("unexpected")
        with self.assertRaises(SystemExit):
            stage_release.verify_artifact(self.directory, TAG, REV)

    def test_only_draft_requests_and_digest_checked_uploads(self):
        current = {
            "id": 55, "tag_name": TAG, "draft": True, "prerelease": True,
            "body": "Existing maintainer notes.", "assets": [], "html_url": "https://github.com/draft",
        }
        writes = []

        def github(method, url, data=None, content_type="application/json"):
            if "/git/ref/tags/" in url:
                raise urllib.error.HTTPError(url, 404, "Not found", {}, None)
            if "/releases?" in url:
                return [current]
            if method == "PATCH":
                payload = json.loads(data)
                self.assertIs(payload["draft"], True)
                self.assertIs(payload["prerelease"], True)
                self.assertEqual(payload["target_commitish"], REV)
                self.assertIn("Existing maintainer notes.", payload["body"])
                current.update(payload)
                writes.append(method)
            elif method == "POST":
                name = url.split("?name=")[-1]
                self.assertIn("/releases/55/assets?", url)
                self.assertEqual(content_type, "application/octet-stream")
                asset = {"state": "uploaded", "name": name, "digest": "sha256:" + hashlib.sha256(data).hexdigest()}
                current["assets"].append(asset)
                writes.append(method)
                return asset
            return current

        with patch.dict("os.environ", {"GITHUB_REPOSITORY": "Swamp3/velocal-ride"}):
            with patch.object(stage_release, "api", side_effect=github):
                entries = stage_release.verify_artifact(self.directory, TAG, REV)
                stage_release.stage(entries, TAG, REV)
                self.assertEqual(writes, ["PATCH"] + ["POST"] * 5)
                writes.clear()
                stage_release.stage(entries, TAG, REV)
                self.assertEqual(writes, ["PATCH"])
                current["draft"] = False
                writes.clear()
                with self.assertRaises(SystemExit):
                    stage_release.stage(entries, TAG, REV)
                self.assertEqual(writes, [])


if __name__ == "__main__":
    unittest.main()
