#!/usr/bin/env python3
"""Unit tests for packaging/gen-update-manifest.py."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent / "gen-update-manifest.py"
SPEC = importlib.util.spec_from_file_location("gen_update_manifest", SCRIPT_PATH)
assert SPEC and SPEC.loader
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


class GenUpdateManifestTests(unittest.TestCase):
    def _setup_fixture(self, tmp: Path, tag: str = "v0.2.0", policy: dict | None = None):
        release_dir = tmp / "release-out"
        release_dir.mkdir()
        tar_bytes = b"fake-tarball-payload-for-sharlayan"
        appimg_bytes = b"fake-appimage-payload-for-sharlayan-v2"
        (release_dir / f"sharlayan-{tag}-x86_64-linux.tar.gz").write_bytes(tar_bytes)
        (release_dir / f"Sharlayan-{tag}-x86_64.AppImage").write_bytes(appimg_bytes)

        policy_path = tmp / "release-policy.json"
        policy_obj = policy if policy is not None else {"min_supported": "0.1.0", "revoked": []}
        policy_path.write_text(json.dumps(policy_obj), encoding="utf-8")
        return release_dir, policy_path, tar_bytes, appimg_bytes

    def test_generates_valid_schema_v1_manifest(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            release_dir, policy_path, tar_bytes, appimg_bytes = self._setup_fixture(
                tmp,
                tag="v0.2.0",
                policy={"min_supported": "0.1.0", "revoked": ["0.1.5", "0.1.5"]},
            )
            out_path = tmp / "out" / "latest.json"

            rc = MOD.main(
                [
                    "--tag",
                    "v0.2.0",
                    "--channel",
                    "beta",
                    "--release-dir",
                    str(release_dir),
                    "--base-url",
                    "https://sharlayan.astrianzheng.cn/",
                    "--github-repo",
                    "Astrian/sharlayan",
                    "--notes-url",
                    "https://github.com/Astrian/sharlayan/releases/tag/v0.2.0",
                    "--policy",
                    str(policy_path),
                    "--published-at",
                    "2026-12-12T12:00:00Z",
                    "--out",
                    str(out_path),
                ]
            )
            self.assertEqual(rc, 0)
            raw = out_path.read_bytes()
            self.assertLessEqual(len(raw), MOD.MAX_MANIFEST_BYTES)
            self.assertTrue(raw.endswith(b"\n"))

            doc = json.loads(raw.decode("utf-8"))
            self.assertEqual(doc["schema"], 1)
            self.assertEqual(doc["channel"], "beta")
            self.assertEqual(doc["version"], "0.2.0")
            self.assertEqual(doc["tag"], "v0.2.0")
            self.assertEqual(doc["published_at"], "2026-12-12T12:00:00Z")
            self.assertEqual(
                doc["notes_url"],
                "https://github.com/Astrian/sharlayan/releases/tag/v0.2.0",
            )
            self.assertEqual(doc["min_supported"], "0.1.0")
            self.assertEqual(doc["revoked"], ["0.1.5"])
            self.assertEqual(len(doc["assets"]), 2)

            tar_asset, app_asset = doc["assets"]
            self.assertEqual(tar_asset["kind"], "tarball")
            self.assertEqual(tar_asset["name"], "sharlayan-v0.2.0-x86_64-linux.tar.gz")
            self.assertEqual(tar_asset["size"], len(tar_bytes))
            self.assertEqual(tar_asset["sha256"], hashlib.sha256(tar_bytes).hexdigest())
            self.assertEqual(
                tar_asset["urls"],
                [
                    "https://sharlayan.astrianzheng.cn/releases/v0.2.0/sharlayan-v0.2.0-x86_64-linux.tar.gz",
                    "https://github.com/Astrian/sharlayan/releases/download/v0.2.0/sharlayan-v0.2.0-x86_64-linux.tar.gz",
                ],
            )

            self.assertEqual(app_asset["kind"], "appimage")
            self.assertEqual(app_asset["name"], "Sharlayan-v0.2.0-x86_64.AppImage")
            self.assertEqual(app_asset["size"], len(appimg_bytes))
            self.assertEqual(app_asset["sha256"], hashlib.sha256(appimg_bytes).hexdigest())
            self.assertEqual(
                app_asset["urls"],
                [
                    "https://sharlayan.astrianzheng.cn/releases/v0.2.0/Sharlayan-v0.2.0-x86_64.AppImage",
                    "https://github.com/Astrian/sharlayan/releases/download/v0.2.0/Sharlayan-v0.2.0-x86_64.AppImage",
                ],
            )

    def test_rejects_prerelease_tag(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            release_dir, policy_path, _, _ = self._setup_fixture(tmp)
            with self.assertRaises(ValueError):
                MOD.build_manifest(
                    tag="v0.2.0-beta.1",
                    channel="beta",
                    release_dir=release_dir,
                    base_url="https://sharlayan.astrianzheng.cn",
                    github_repo="Astrian/sharlayan",
                    notes_url="https://github.com/Astrian/sharlayan/releases/tag/v0.2.0",
                    policy_path=policy_path,
                )

    def test_rejects_non_https_base_url(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            release_dir, policy_path, _, _ = self._setup_fixture(tmp)
            with self.assertRaises(ValueError):
                MOD.build_manifest(
                    tag="v0.2.0",
                    channel="beta",
                    release_dir=release_dir,
                    base_url="http://sharlayan.astrianzheng.cn",
                    github_repo="Astrian/sharlayan",
                    notes_url="https://github.com/Astrian/sharlayan/releases/tag/v0.2.0",
                    policy_path=policy_path,
                )

    def test_rejects_missing_appimage(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            release_dir, policy_path, _, _ = self._setup_fixture(tmp)
            (release_dir / "Sharlayan-v0.2.0-x86_64.AppImage").unlink()
            with self.assertRaises(FileNotFoundError):
                MOD.build_manifest(
                    tag="v0.2.0",
                    channel="beta",
                    release_dir=release_dir,
                    base_url="https://sharlayan.astrianzheng.cn",
                    github_repo="Astrian/sharlayan",
                    notes_url="https://github.com/Astrian/sharlayan/releases/tag/v0.2.0",
                    policy_path=policy_path,
                )

    def test_rejects_revoking_current_version(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            release_dir, policy_path, _, _ = self._setup_fixture(
                tmp, policy={"min_supported": "0.1.0", "revoked": ["0.2.0"]}
            )
            with self.assertRaises(ValueError):
                MOD.build_manifest(
                    tag="v0.2.0",
                    channel="beta",
                    release_dir=release_dir,
                    base_url="https://sharlayan.astrianzheng.cn",
                    github_repo="Astrian/sharlayan",
                    notes_url="https://github.com/Astrian/sharlayan/releases/tag/v0.2.0",
                    policy_path=policy_path,
                )

    def test_embeds_and_sanitizes_optional_tag_notes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            release_dir, policy_path, _, _ = self._setup_fixture(tmp)

            # Trivial default tag message ("Release v0.2.0") is omitted
            trivial = tmp / "trivial.md"
            trivial.write_text("Release v0.2.0\n", encoding="utf-8")
            m_trivial = MOD.build_manifest(
                tag="v0.2.0",
                channel="beta",
                release_dir=release_dir,
                base_url="https://sharlayan.astrianzheng.cn",
                github_repo="Astrian/sharlayan",
                notes_url="https://github.com/Astrian/sharlayan/releases/tag/v0.2.0",
                policy_path=policy_path,
                notes_file=trivial,
            )
            self.assertNotIn("notes", m_trivial)

            # Rich CJK release notes are embedded cleanly
            notes_file = tmp / "notes.md"
            notes_file.write_text("- 新增双源自动更新\n- 修复背景图裁切\n", encoding="utf-8")
            m_rich = MOD.build_manifest(
                tag="v0.2.0",
                channel="beta",
                release_dir=release_dir,
                base_url="https://sharlayan.astrianzheng.cn",
                github_repo="Astrian/sharlayan",
                notes_url="https://github.com/Astrian/sharlayan/releases/tag/v0.2.0",
                policy_path=policy_path,
                notes_file=notes_file,
            )
            self.assertEqual(m_rich["notes"], "- 新增双源自动更新\n- 修复背景图裁切")

            # Oversized notes are truncated within MAX_NOTES_BYTES on a valid UTF-8 boundary
            huge = tmp / "huge.md"
            huge.write_text("更新内容：" + ("测试" * 1000), encoding="utf-8")
            m_huge = MOD.build_manifest(
                tag="v0.2.0",
                channel="beta",
                release_dir=release_dir,
                base_url="https://sharlayan.astrianzheng.cn",
                github_repo="Astrian/sharlayan",
                notes_url="https://github.com/Astrian/sharlayan/releases/tag/v0.2.0",
                policy_path=policy_path,
                notes_file=huge,
            )
            self.assertLessEqual(len(m_huge["notes"].encode("utf-8")), MOD.MAX_NOTES_BYTES)
            self.assertTrue(m_huge["notes"].endswith("…"))


if __name__ == "__main__":
    unittest.main()
