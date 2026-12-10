from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import runpy
from threading import Thread
import unittest
from unittest.mock import patch


refresh = runpy.run_path(str(Path(__file__).with_name("refresh-release.py")))
latest_release = refresh["latest_release"]
attachment_size = refresh["attachment_size"]
GITHUB = "https://github.com/DaydreamZXG/yeschoy/releases"
GITEE = "https://gitee.com/zeng-xiangguo/yeschoy/releases"
WINDOWS = "yeschoy-1.2.3-community-windows-x86_64-installer.exe"
MAC = "yeschoy-1.2.3-community-macos-universal-installer.dmg"
SUMS = f"{'a' * 64}  {WINDOWS}\n{'b' * 64}  {MAC}\n"


class DownloadRoutingTest(unittest.TestCase):
    def fetch(self, url):
        return {
            f"{GITHUB}/latest/download/latest.json": '{"version":"1.2.3"}',
            f"{GITHUB}/download/v1.2.3/SHA256SUMS.txt": SUMS,
        }[url]

    def test_mirrors_available_matching_asset_and_preserves_checksum(self):
        mirror = f"{GITEE}/download/v1.2.3/{WINDOWS}"
        sizes = {
            mirror: 100,
            f"{GITHUB}/download/v1.2.3/{WINDOWS}": 100,
            f"{GITEE}/download/v1.2.3/{MAC}": None,
        }
        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch, "attachment_size": sizes.__getitem__,
        }):
            result = latest_release()["installers"]
        self.assertEqual(result["windows"], {"url": mirror, "sha256": "a" * 64})
        self.assertEqual(result["mac"]["url"], f"{GITHUB}/download/v1.2.3/{MAC}")

    def test_wrong_size_or_unavailable_asset_keeps_github(self):
        windows = f"{GITEE}/download/v1.2.3/{WINDOWS}"
        mac = f"{GITEE}/download/v1.2.3/{MAC}"
        def size(url):
            if url == mac:
                raise TimeoutError
            return 99 if url == windows else 100

        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch, "attachment_size": size,
        }):
            result = latest_release()["installers"]
        self.assertEqual(result["windows"]["url"], f"{GITHUB}/download/v1.2.3/{WINDOWS}")
        self.assertEqual(result["mac"]["url"], f"{GITHUB}/download/v1.2.3/{MAC}")

    def test_attachment_size_keeps_head_across_redirect(self):
        class RedirectHandler(BaseHTTPRequestHandler):
            def do_HEAD(self):
                if self.path == "/redirect":
                    self.send_response(302)
                    self.send_header("Location", "/file")
                else:
                    self.send_response(200)
                    self.send_header("Content-Type", "application/octet-stream")
                    self.send_header("Content-Length", "4242")
                self.end_headers()

            def log_message(self, *_args):
                pass

        with HTTPServer(("127.0.0.1", 0), RedirectHandler) as server:
            worker = Thread(target=server.serve_forever)
            worker.start()
            try:
                self.assertEqual(attachment_size(f"http://127.0.0.1:{server.server_port}/redirect"), 4242)
            finally:
                server.shutdown()
                worker.join()


if __name__ == "__main__":
    unittest.main()
