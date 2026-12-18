import json
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch


module = runpy.run_path(str(Path(__file__).with_name("mirror-r2-release.py")))
rewrite_manifest = module["rewrite_manifest"]
mirror = module["mirror"]


class MirrorR2ReleaseTest(unittest.TestCase):
    def sample_manifest(self):
        return {
            "schemaVersion": 2,
            "variant": "community",
            "version": "0.5.12",
            "notes": "release notes",
            "pub_date": "2026-12-16T21:00:58.203Z",
            "platforms": {
                "windows-x86_64": {
                    "url": "https://github.com/DaydreamZXG/yeschoy/releases/download/v0.5.12/yeschoy-0.5.12-community-windows-x86_64-installer.exe",
                    "signature": "sig-win",
                },
                "darwin-aarch64": {
                    "url": "https://github.com/DaydreamZXG/yeschoy/releases/download/v0.5.12/yeschoy-0.5.12-community-macos-universal.app.tar.gz",
                    "signature": "sig-mac",
                },
            },
        }

    def test_rewrite_manifest_points_platforms_to_r2_and_keeps_signatures(self):
        original = self.sample_manifest()
        rewritten = rewrite_manifest(original, "v0.5.12", "https://dl.yeschoy.app/")
        self.assertEqual(
            rewritten["platforms"]["windows-x86_64"]["url"],
            "https://dl.yeschoy.app/releases/v0.5.12/yeschoy-0.5.12-community-windows-x86_64-installer.exe",
        )
        self.assertEqual(
            rewritten["platforms"]["darwin-aarch64"]["url"],
            "https://dl.yeschoy.app/releases/v0.5.12/yeschoy-0.5.12-community-macos-universal.app.tar.gz",
        )
        self.assertEqual(rewritten["platforms"]["windows-x86_64"]["signature"], "sig-win")
        self.assertEqual(rewritten["platforms"]["darwin-aarch64"]["signature"], "sig-mac")
        # 不修改原 dict
        self.assertIn("github.com", original["platforms"]["windows-x86_64"]["url"])

    def test_rewrite_manifest_preserves_min_version(self):
        original = {**self.sample_manifest(), "minVersion": "0.5.12"}
        rewritten = rewrite_manifest(original, "v0.5.12", "https://dl.yeschoy.app")
        self.assertEqual(rewritten.get("minVersion"), "0.5.12")

    def test_rewrite_manifest_rejects_mismatched_tag_and_bad_url(self):
        manifest = self.sample_manifest()
        with self.assertRaises(ValueError):
            rewrite_manifest(manifest, "v0.5.13", "https://dl.yeschoy.app")
        with self.assertRaises(ValueError):
            rewrite_manifest(manifest, "v0.5.12", "http://dl.yeschoy.app")
        with self.assertRaises(ValueError):
            rewrite_manifest(manifest, "bad-tag", "https://dl.yeschoy.app")

    def test_mirror_uploads_versioned_assets_before_latest_pointers(self):
        with TemporaryDirectory() as tmp:
            release_dir = Path(tmp)
            (release_dir / "latest.json").write_text(
                json.dumps(self.sample_manifest()), encoding="utf-8"
            )
            (release_dir / "SHA256SUMS.txt").write_text("a" * 64 + "  a.dmg\n", encoding="utf-8")
            (release_dir / "yeschoy-0.5.12-community-macos-universal-installer.dmg").write_bytes(
                b"dmg-bytes"
            )

            uploaded = []

            def fake_run(cmd, *, env, check):
                self.assertTrue(check)
                self.assertEqual(env["AWS_ACCESS_KEY_ID"], "ak")
                self.assertEqual(env["AWS_SECRET_ACCESS_KEY"], "sk")
                src = Path(cmd[3])
                dst = cmd[4]
                cache_idx = cmd.index("--cache-control") + 1
                uploaded.append((dst, cmd[cache_idx], src.read_text(encoding="utf-8", errors="ignore")))

            with patch.dict(mirror.__globals__, {"subprocess": type("S", (), {"run": staticmethod(fake_run)})}):
                mirror(
                    "v0.5.12",
                    release_dir,
                    endpoint="https://acct.r2.cloudflarestorage.com/",
                    bucket="yeschoy-releases1",
                    public_url="https://dl.yeschoy.app",
                    access_key="ak",
                    secret_key="sk",
                )

            keys = [item[0] for item in uploaded]
            self.assertEqual(
                keys,
                [
                    "s3://yeschoy-releases1/releases/v0.5.12/SHA256SUMS.txt",
                    "s3://yeschoy-releases1/releases/v0.5.12/yeschoy-0.5.12-community-macos-universal-installer.dmg",
                    "s3://yeschoy-releases1/releases/v0.5.12/latest.json",
                    "s3://yeschoy-releases1/releases/latest/SHA256SUMS.txt",
                    "s3://yeschoy-releases1/releases/latest/latest.json",
                ],
            )
            # 不可变版本目录长缓存，latest 指针 no-store
            self.assertIn("immutable", uploaded[0][1])
            self.assertIn("immutable", uploaded[1][1])
            self.assertIn("immutable", uploaded[2][1])
            self.assertEqual(uploaded[3][1], "no-store")
            self.assertEqual(uploaded[4][1], "no-store")
            latest_payload = json.loads(uploaded[4][2])
            self.assertEqual(
                latest_payload["platforms"]["darwin-aarch64"]["url"],
                "https://dl.yeschoy.app/releases/v0.5.12/yeschoy-0.5.12-community-macos-universal.app.tar.gz",
            )


if __name__ == "__main__":
    unittest.main()
