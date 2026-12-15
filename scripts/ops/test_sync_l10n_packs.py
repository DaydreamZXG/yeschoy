import importlib.util
import json
import pathlib
import tempfile
import unittest
import zipfile

MODULE_PATH = pathlib.Path(__file__).with_name("sync-l10n-packs.py")
SPEC = importlib.util.spec_from_file_location("sync_l10n_packs", MODULE_PATH)
assert SPEC and SPEC.loader
sync_l10n = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(sync_l10n)


class SyncL10nPacksTests(unittest.TestCase):
    def test_deterministic_zip_rejects_scripts_and_traversal(self) -> None:
        good = sync_l10n.build_deterministic_zip(
            {
                "pack.json": b'{"schemaVersion":1}',
                "frontend-zh-CN.json": '{"hello":"你好"}'.encode("utf-8"),
                "Localizable-zh-CN.strings": '"Quit" = "退出";'.encode("utf-16"),
            }
        )
        good_again = sync_l10n.build_deterministic_zip(
            {
                "Localizable-zh-CN.strings": '"Quit" = "退出";'.encode("utf-16"),
                "frontend-zh-CN.json": '{"hello":"你好"}'.encode("utf-8"),
                "pack.json": b'{"schemaVersion":1}',
            }
        )
        self.assertEqual(good, good_again)

        with self.assertRaises(ValueError):
            sync_l10n.build_deterministic_zip({"patch.py": b"print(1)"})
        with self.assertRaises(ValueError):
            sync_l10n.build_deterministic_zip({"../evil.json": b"{}"})
        with self.assertRaises(json.JSONDecodeError):
            sync_l10n.build_deterministic_zip({"bad.json": b"{not-json"})

    def test_build_all_from_local_dirs_matches_rust_manifest_contract(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            claude_dir = root / "claude"
            (claude_dir / "translations").mkdir(parents=True)
            (claude_dir / "translations" / "zh-CN.json").write_text(
                '{"hello":"你好"}', encoding="utf-8"
            )
            (claude_dir / "translations" / "desktop-zh-CN.json").write_text(
                '{"Quit":"退出"}', encoding="utf-8"
            )
            # Untrusted script in upstream repo must never enter the generated pack!
            (claude_dir / "patch.py").write_text("import os", encoding="utf-8")

            codex_dir = root / "codex"
            (codex_dir / "translations").mkdir(parents=True)
            (codex_dir / "translations" / "native-menu-zh-CN.json").write_text(
                '{"menu.file":"文件"}', encoding="utf-8"
            )

            out_dir = root / "out"
            rc = sync_l10n.main(
                [
                    "--output",
                    str(out_dir),
                    "--claude-dir",
                    str(claude_dir),
                    "--claude-version",
                    "1.4.32",
                    "--codex-dir",
                    str(codex_dir),
                    "--codex-version",
                    "0.1.2",
                ]
            )
            self.assertEqual(rc, 0)

            manifest = json.loads((out_dir / "manifest.json").read_text("utf-8"))
            self.assertEqual(manifest["schemaVersion"], 1)
            self.assertEqual(len(manifest["packs"]), 2)

            by_tool = {p["toolId"]: p for p in manifest["packs"]}
            self.assertEqual(
                set(by_tool["claude_desktop"].keys()),
                {
                    "toolId",
                    "locale",
                    "version",
                    "filename",
                    "sha256",
                    "size",
                    "sourceRepo",
                    "sourceRelease",
                    "license",
                },
            )
            claude_zip = out_dir / by_tool["claude_desktop"]["filename"]
            self.assertEqual(
                sync_l10n.sha256_bytes(claude_zip.read_bytes()),
                by_tool["claude_desktop"]["sha256"],
            )
            with zipfile.ZipFile(claude_zip) as zf:
                names = set(zf.namelist())
                self.assertIn("pack.json", names)
                self.assertIn("frontend-zh-CN.json", names)
                self.assertIn("desktop-zh-CN.json", names)
                self.assertNotIn("patch.py", names)


if __name__ == "__main__":
    unittest.main()
