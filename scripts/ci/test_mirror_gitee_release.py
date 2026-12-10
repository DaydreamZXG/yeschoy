import json
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import Mock, patch


mirror = runpy.run_path(str(Path(__file__).with_name("mirror-gitee-release.py")))["mirror"]
push_refs = mirror.__globals__["push_refs"]


class MirrorReleaseTest(unittest.TestCase):
    def test_backfill_pushes_current_github_main_and_the_selected_tag(self):
        with patch("subprocess.run") as run, patch("subprocess.check_output", return_value="abc123\n"):
            self.assertEqual(push_refs("v1.2.3", b"test-token"), "abc123")
        self.assertEqual(run.call_args.args[0][-2:], [
            "refs/remotes/origin/main:refs/heads/main",
            "refs/tags/v1.2.3:refs/tags/v1.2.3",
        ])

    def test_creates_release_and_uploads_missing_in_limit_attachments_smallest_first(self):
        def request(path, **kwargs):
            if path == "/tags/v1.2.3":
                self.assertEqual(kwargs, {
                    "args": ("--header", "@-"), "data": b"Authorization: Bearer test-token\n",
                })
                return None
            if not path:
                self.assertEqual(kwargs["args"], ("--json", "@-"))
                self.assertEqual(json.loads(kwargs["data"]), {
                    "access_token": "test-token", "tag_name": "v1.2.3", "name": "YesChoy 1.2.3",
                    "body": "Release notes", "target_commitish": "abc123",
                })
                return {"id": 123}
            if path == "/123/attach_files?per_page=100&page=1":
                return [{"name": "already.sig", "size": 1}]
            self.assertEqual(path, "/123/attach_files")
            self.assertEqual(kwargs["data"], b"test-token")
            self.assertEqual(kwargs["args"][:3], ("--form", "access_token=<-", "--form"))
            file = Path(kwargs["args"][3].removeprefix("file=@"))
            uploaded.append(file.name)
            return {"name": file.name, "size": file.stat().st_size}

        uploaded = []
        push = Mock(return_value="abc123")
        with TemporaryDirectory() as temp, patch.dict(mirror.__globals__, {
            "request": request, "push_refs": push, "MAX_ATTACHMENT_BYTES": 100,
        }):
            directory = Path(temp)
            (directory / "latest.json").write_text('{"version":"1.2.3","notes":"Release notes"}')
            (directory / "a-large.AppImage").write_bytes(b"." * 99)
            (directory / "already.sig").write_bytes(b".")
            (directory / "missing.exe").write_bytes(b"...")
            (directory / "too-big.AppImage").write_bytes(b"." * 101)
            self.assertEqual(mirror("v1.2.3", directory, b"test-token"), 0)
        push.assert_called_once_with("v1.2.3", b"test-token")
        self.assertEqual(uploaded, ["missing.exe", "latest.json", "a-large.AppImage"])

    def test_rerun_skips_complete_attachments_and_does_not_duplicate_conflicts(self):
        request = Mock(side_effect=[
            {"id": 123},
            [{"name": "latest.json", "size": 19}, {"name": "conflict.exe", "size": 1}],
        ])
        with TemporaryDirectory() as temp, patch.dict(mirror.__globals__, {
            "request": request, "push_refs": Mock(),
        }):
            directory = Path(temp)
            (directory / "latest.json").write_text('{"version":"1.2.3"}')
            (directory / "conflict.exe").write_bytes(b"..")
            self.assertEqual(mirror("v1.2.3", directory, b"test-token"), 1)
        self.assertEqual(request.call_count, 2)


if __name__ == "__main__":
    unittest.main()
