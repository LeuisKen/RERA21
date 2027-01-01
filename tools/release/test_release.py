"""Exercise release labels and receipts without pushing a tag or publishing a build."""

import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import call, patch

import manifest
import package


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


class DiskImageTest(unittest.TestCase):
    busy = subprocess.CompletedProcess(["hdiutil", "create"], 1,
                                       stderr="hdiutil: create failed - Resource busy\n")

    @patch("package.time.sleep")
    @patch("package.subprocess.run")
    def test_busy_image_recovers(self, run, sleep):
        run.side_effect = [self.busy, subprocess.CompletedProcess(["hdiutil"], 0, stderr="")]
        package.create_dmg(Path("stage"), Path("game.dmg"))
        sleep.assert_called_once_with(1)
        self.assertEqual(run.call_count, 2)
        self.assertEqual(run.call_args_list[0], run.call_args_list[1])
        self.assertEqual(run.call_args.kwargs["env"]["LC_ALL"], "C")

    @patch("package.time.sleep")
    @patch("package.subprocess.run")
    def test_persistent_busy_image_fails(self, run, sleep):
        run.return_value = self.busy
        with self.assertRaises(subprocess.CalledProcessError):
            package.create_dmg(Path("stage"), Path("game.dmg"))
        self.assertEqual(run.call_count, 4)
        self.assertEqual(sleep.call_args_list, [call(1), call(2), call(4)])

    @patch("package.time.sleep")
    @patch("package.subprocess.run")
    def test_other_errors_fail_immediately(self, run, sleep):
        run.return_value = subprocess.CompletedProcess(
            ["hdiutil", "create"], 1, stderr="hdiutil: create failed - No space left on device\n")
        with self.assertRaises(subprocess.CalledProcessError) as error:
            package.create_dmg(Path("stage"), Path("game.dmg"))
        self.assertEqual(error.exception.stderr, run.return_value.stderr)
        run.assert_called_once()
        sleep.assert_not_called()


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(tmp.name)
        self.core = Path("crates/engine-core")
        self.core.mkdir(parents=True)
        self.notes = Path("tools/release/NOTES.md")
        self.notes.parent.mkdir(parents=True)
        shutil.copyfile(package.ROOT / self.notes, self.notes)
        env = patch.dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GITHUB_RUN_ID="11",
                         GITHUB_REPOSITORY="test/game", GITHUB_RUN_ATTEMPT="1",
                         RERA21_RELEASE_VERSION="")
        env.start()
        self.addCleanup(env.stop)
        git("init", "-q", "-b", "main")
        git("config", "user.name", "Release Test")
        git("config", "user.email", "test@example.invalid")
        git("add", str(self.notes))
        git("commit", "-qm", "verified")
        sha = git("rev-parse", "HEAD")
        os.environ["GITHUB_SHA"] = sha
        git("update-ref", "refs/remotes/origin/main", sha)
        self.run_info = dict(event="push", head_branch="main", head_sha=sha,
                             status="completed", conclusion="success")
        self.tag = "v12.34.56"

    def test_windows_stack_is_set_by_the_binary_package(self):
        exe = Path.cwd() / ("host-build" + package.EXT)
        script = package.ROOT / "apps/desktop/build.rs"
        subprocess.run(["rustc", "--edition=2024", script, "-o", exe], check=True)
        for system, abi, expected in [
            ("windows", "msvc", "/STACK:8388608"),
            ("windows", "gnu", "-Wl,--stack,8388608"),
            ("linux", "gnu", None),
        ]:
            with self.subTest(system=system, abi=abi):
                env = dict(os.environ, CARGO_CFG_TARGET_OS=system, CARGO_CFG_TARGET_ENV=abi)
                output = subprocess.check_output([exe], env=env, text=True)
                flags = [line for line in output.splitlines() if line.startswith("cargo:rustc-link-arg")]
                self.assertEqual(flags, ["cargo:rustc-link-arg-bins=" + expected] if expected else [])

    def test_desktop_and_package_share_labels(self):
        exe = Path.cwd() / ("build" + package.EXT)
        subprocess.run(["rustc", "--edition=2024", package.ROOT / self.core / "build.rs",
                        "-o", exe], check=True)
        for tag in ("", "v0.0.0", self.tag, "0.2.1", "v1.2", "v1.2.3.4", "v1.00.3",
                    "v1.2.3-beta", "v1.2.3+meta", "v１.2.3", "v1.2.3\n", "v1/2/3"):
            with self.subTest(tag=tag):
                os.environ["RERA21_RELEASE_VERSION"] = tag
                out = subprocess.run([exe], cwd=self.core, capture_output=True, text=True)
                if tag in ("", "v0.0.0", self.tag):
                    label = tag or self.run_info["head_sha"][:8]
                    self.assertEqual(out.returncode, 0, out.stderr)
                    self.assertIn("cargo:rustc-env=RERA21_BUILD_LABEL=RERA21 " + label,
                                  out.stdout.splitlines())
                    self.assertEqual(package.build_id(), label)
                    if tag:
                        self.assertEqual(package.version(), tag[1:])
                else:
                    self.assertNotEqual(out.returncode, 0)
                    with self.assertRaises(ValueError):
                        package.build_id()

    def test_official_release_requires_catalog(self):
        os.environ.update(RERA21_RESOURCE_CATALOG_URL="", RERA21_RESOURCE_PUBLIC_KEY="",
                          RERA21_RESOURCE_CHANNEL="", RERA21_RELEASE_VERSION=self.tag)
        package.check_catalog()  # A third-party build may omit the catalog.
        os.environ["GITHUB_REPOSITORY"] = "ra2web/RERA21"
        with self.assertRaisesRegex(SystemExit, "Official releases"):
            package.check_catalog()
        os.environ["RERA21_RELEASE_VERSION"] = ""
        package.check_catalog()
        os.environ.update(RERA21_RELEASE_VERSION=self.tag,
                          RERA21_RESOURCE_CATALOG_URL="https://example.invalid/catalog")
        with self.assertRaisesRegex(SystemExit, "PUBLIC_KEY"):
            package.check_catalog()
        os.environ["RERA21_RESOURCE_PUBLIC_KEY"] = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA="
        package.check_catalog()
        os.environ["RERA21_RESOURCE_CATALOG_URL"] = ""
        with self.assertRaisesRegex(SystemExit, "CATALOG_URL"):
            package.check_catalog()

    def test_only_checked_main_commits_can_ship(self):
        os.environ["RERA21_RELEASE_VERSION"] = self.tag
        git("tag", "-a", self.tag, "-m", "local test")
        runs = {"workflow_runs": [self.run_info]}
        package.check_tag(runs)
        for key, value in (("conclusion", "failure"), ("conclusion", None),
                           ("status", "in_progress"), ("head_sha", "0" * 40), ("head_branch", "other"),
                           ("event", "pull_request")):
            with self.subTest(field=key, value=value), self.assertRaises(ValueError):
                package.check_tag({"workflow_runs": [{**self.run_info, key: value}]})
        with self.assertRaises(ValueError):
            package.check_tag({"workflow_runs": []})
        git("commit", "-q", "--allow-empty", "-m", "unmerged")
        self.run_info["head_sha"] = os.environ["GITHUB_SHA"] = git("rev-parse", "HEAD")
        with self.assertRaisesRegex(ValueError, "checkout"):
            package.check_tag(runs)
        os.environ["RERA21_RELEASE_VERSION"] = "v12.34.57"
        git("tag", "v12.34.57")
        with self.assertRaisesRegex(ValueError, "already on main"):
            package.check_tag(runs)

    def test_archive_names_checksums_and_notes(self):
        os.environ["RERA21_RELEASE_VERSION"] = self.tag
        incoming = Path("packages")
        incoming.mkdir()
        for target in manifest.TARGETS:
            archive = incoming / f"RERA21-{self.tag}-{target}"
            archive.write_bytes(target.encode())
            manifest.record(archive)
        manifest.assemble()
        dist = Path("dist")
        info = json.loads((dist / "BUILDINFO.json").read_text())
        self.assertEqual(info["tag"], self.tag)
        self.assertEqual(info["commit"], self.run_info["head_sha"])
        self.assertEqual(len(info["packages"]), 5)
        notes = Path("release-notes.md").read_text(encoding="utf-8")
        self.assertTrue(notes.startswith(f"# RERA21 {self.tag}\n"))
        for row in info["packages"]:
            self.assertTrue(row["name"].startswith(f"RERA21-{self.tag}-"))
            self.assertIn(row["name"], notes)
        for algorithm in ("sha256", "md5"):
            lines = (dist / (algorithm.upper() + "SUMS")).read_text().splitlines()
            self.assertEqual(len(lines), 6)
            for line in lines:
                digest, name = line.split("  ")
                self.assertEqual(digest, manifest.digest(dist / name)[algorithm])


if __name__ == "__main__":
    unittest.main()
