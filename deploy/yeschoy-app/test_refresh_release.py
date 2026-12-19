from email.message import Message
from html import escape
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
from io import StringIO
import json
from pathlib import Path
import runpy
import ssl
from tempfile import TemporaryDirectory
from threading import Thread
import unittest
from unittest.mock import ANY, MagicMock, Mock, call, patch
from urllib.error import HTTPError, URLError


refresh = runpy.run_path(str(Path(__file__).with_name("refresh-release.py")))
latest_release = refresh["latest_release"]
snippet = refresh["snippet"]
attachment_size = refresh["attachment_size"]
attachment_sha256 = refresh["attachment_sha256"]
parse_changelog = refresh["parse_changelog"]
GITHUB = "https://github.com/DaydreamZXG/yeschoy/releases"
R2 = "https://dl.yeschoy.app/releases"
GITEE = "https://gitee.com/kevincatcat/yeschoy/releases"
WINDOWS = "yeschoy-1.2.3-community-windows-x86_64-installer.exe"
MAC = "yeschoy-1.2.3-community-macos-universal-installer.dmg"
SUMS = f"{'a' * 64}  {WINDOWS}\n{'b' * 64}  {MAC}\n"


class DownloadRoutingTest(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.cache = Path(directory.name) / ".gitee-verified.json"
        sleep = patch("time.sleep")
        self.sleep = sleep.start()
        self.addCleanup(sleep.stop)
        r2_off = patch.dict(latest_release.__globals__, {"R2_BASE": ""})
        r2_off.start()
        self.addCleanup(r2_off.stop)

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
            f"{GITHUB}/download/v1.2.3/{MAC}": 100,
            f"{GITEE}/download/v1.2.3/{MAC}": None,
        }
        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch, "attachment_size": lambda url, **_: sizes[url],
            "attachment_sha256": Mock(return_value="a" * 64),
        }):
            result = latest_release(self.cache)["installers"]
        self.assertEqual(
            result["windows"],
            {"url": mirror, "githubUrl": f"{GITHUB}/download/v1.2.3/{WINDOWS}", "sha256": "a" * 64},
        )
        self.assertEqual(result["mac"]["url"], f"{GITHUB}/download/v1.2.3/{MAC}")
        self.assertNotIn("githubUrl", result["mac"])

    def test_wrong_size_or_unavailable_asset_keeps_github(self):
        windows = f"{GITEE}/download/v1.2.3/{WINDOWS}"
        mac = f"{GITEE}/download/v1.2.3/{MAC}"
        def size(url, **_):
            if url == mac:
                raise TimeoutError
            return 99 if url == windows else 100

        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch, "attachment_size": size,
        }):
            result = latest_release(self.cache)["installers"]
        self.assertEqual(result["windows"]["url"], f"{GITHUB}/download/v1.2.3/{WINDOWS}")
        self.assertEqual(result["mac"]["url"], f"{GITHUB}/download/v1.2.3/{MAC}")

    def test_same_size_wrong_sha256_keeps_github_and_logs(self):
        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch, "attachment_size": Mock(return_value=100),
            "attachment_sha256": Mock(return_value="0" * 64),
        }), patch("sys.stderr", new_callable=StringIO) as stderr:
            result = latest_release(self.cache)["installers"]
        self.assertEqual(result["windows"]["url"], f"{GITHUB}/download/v1.2.3/{WINDOWS}")
        self.assertIn("SHA-256 mismatch; using GitHub", stderr.getvalue())
        self.assertFalse(self.cache.exists())

    def test_cache_hit_does_not_redownload_and_asset_size_change_invalidates_it(self):
        mirror = f"{GITEE}/download/v1.2.3/{WINDOWS}"
        size = Mock(return_value=100)
        digest = Mock(side_effect=["a" * 64, "b" * 64, "0" * 64, "b" * 64])
        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch, "attachment_size": size, "attachment_sha256": digest,
        }):
            self.assertEqual(latest_release(self.cache)["installers"]["windows"]["url"], mirror)
            self.assertTrue(self.cache.is_file())
            self.assertEqual(latest_release(self.cache)["installers"]["windows"]["url"], mirror)
            self.assertEqual(digest.call_count, 2)
            size.return_value = 101
            result = latest_release(self.cache)["installers"]
        self.assertEqual(result["windows"]["url"], f"{GITHUB}/download/v1.2.3/{WINDOWS}")
        digest.assert_any_call(mirror, 101, deadline=ANY)

    def test_transient_gitee_errors_keep_only_current_verified_route(self):
        mirror = f"{GITEE}/download/v1.2.3/{WINDOWS}"
        mac = f"{GITEE}/download/v1.2.3/{MAC}"
        records = {
            "windows": ["1.2.3", WINDOWS, mirror, 100, "a" * 64],
            "mac": ["1.2.3", MAC, mac, 99, "b" * 64],
        }
        for error in (
            TimeoutError("timed out"),
            URLError(ssl.SSLError("handshake failed")),
            ConnectionResetError("connection reset"),
            HTTPError(mirror, 429, "rate limited", None, None),
            HTTPError(mirror, 503, "unavailable", None, None),
        ):
            with self.subTest(error=error):
                self.cache.write_text(json.dumps(records))
                self.sleep.reset_mock()

                def size(url, **_):
                    if url.startswith(GITEE):
                        raise error
                    return 100

                probe = Mock(side_effect=size)
                with patch.dict(latest_release.__globals__, {
                    "fetch": self.fetch, "attachment_size": probe,
                    "attachment_sha256": Mock(side_effect=AssertionError("unexpected download")),
                }):
                    result = latest_release(self.cache)["installers"]
                self.assertEqual(result["windows"]["url"], mirror)
                self.assertEqual(result["mac"]["url"], f"{GITHUB}/download/v1.2.3/{MAC}")
                self.assertEqual(json.loads(self.cache.read_text()), {"windows": records["windows"]})
                self.assertEqual(probe.call_args_list.count(call(mirror, timeout=12)), 3)
                self.assertEqual(self.sleep.call_args_list, [call(1), call(2), call(1), call(2)])

    def test_explicit_gitee_404_and_size_mismatch_invalidate_cached_routes(self):
        mirror = f"{GITEE}/download/v1.2.3/{WINDOWS}"
        mac = f"{GITEE}/download/v1.2.3/{MAC}"
        self.cache.write_text(json.dumps({
            "windows": ["1.2.3", WINDOWS, mirror, 100, "a" * 64],
            "mac": ["1.2.3", MAC, mac, 100, "b" * 64],
        }))

        def size(url, **_):
            if url == mirror:
                raise HTTPError(url, 404, "not found", None, None)
            return 99 if url == mac else 100

        probe = Mock(side_effect=size)
        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch, "attachment_size": probe,
        }):
            result = latest_release(self.cache)["installers"]
        self.assertEqual(result["windows"]["url"], f"{GITHUB}/download/v1.2.3/{WINDOWS}")
        self.assertEqual(result["mac"]["url"], f"{GITHUB}/download/v1.2.3/{MAC}")
        self.assertEqual(json.loads(self.cache.read_text()), {})
        self.assertEqual(probe.call_args_list.count(call(mirror, timeout=12)), 1)
        self.sleep.assert_not_called()

    def test_gitee_html_and_http_410_invalidate_cached_routes(self):
        mirror = f"{GITEE}/download/v1.2.3/{WINDOWS}"
        mac = f"{GITEE}/download/v1.2.3/{MAC}"
        self.cache.write_text(json.dumps({
            "windows": ["1.2.3", WINDOWS, mirror, 100, "a" * 64],
            "mac": ["1.2.3", MAC, mac, 100, "b" * 64],
        }))

        def open_head(request, *, timeout):
            url = request.full_url
            if url == mac:
                raise HTTPError(url, 410, "gone", None, None)
            headers = Message()
            headers["Content-Type"] = "text/html" if url == mirror else "application/octet-stream"
            headers["Content-Length"] = "100"
            response = MagicMock()
            response.__enter__.return_value = Mock(status=200, headers=headers)
            return response

        opener = Mock()
        opener.open.side_effect = open_head
        with patch.dict(latest_release.__globals__, {"fetch": self.fetch}), patch(
            "urllib.request.build_opener", return_value=opener,
        ):
            result = latest_release(self.cache)["installers"]
        self.assertEqual(result["windows"]["url"], f"{GITHUB}/download/v1.2.3/{WINDOWS}")
        self.assertEqual(result["mac"]["url"], f"{GITHUB}/download/v1.2.3/{MAC}")
        self.assertEqual(json.loads(self.cache.read_text()), {})
        self.assertEqual(opener.open.call_count, 4)
        self.sleep.assert_not_called()

    def test_retries_stream_failure_then_uses_verified_download(self):
        mirror = f"{GITEE}/download/v1.2.3/{WINDOWS}"
        mac = f"{GITEE}/download/v1.2.3/{MAC}"
        digest = Mock(side_effect=[ConnectionResetError, "a" * 64])
        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch, "attachment_size": lambda url, **_: None if url == mac else 100,
            "attachment_sha256": digest,
        }):
            result = latest_release(self.cache)["installers"]
        self.assertEqual(result["windows"]["url"], mirror)
        self.assertEqual(digest.call_args_list, [call(mirror, 100, deadline=ANY)] * 2)
        self.sleep.assert_called_once_with(1)

    def test_streamed_attachment_checks_digest_and_full_length(self):
        data = b"install bytes" * 100_000

        class DownloadHandler(BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, *_args):
                pass

        with HTTPServer(("127.0.0.1", 0), DownloadHandler) as server:
            worker = Thread(target=server.serve_forever)
            worker.start()
            try:
                url = f"http://127.0.0.1:{server.server_port}/file"
                self.assertEqual(attachment_sha256(url, len(data)), hashlib.sha256(data).hexdigest())
                with self.assertRaisesRegex(ValueError, "download size"):
                    attachment_sha256(url, len(data) + 1)
            finally:
                server.shutdown()
                worker.join()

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

    def test_rejects_malformed_version_and_nginx_injection_in_manifest(self):
        for bad_version in (
            "",
            "1.2.3\nlocation /evil { alias /etc/passwd; }",
            "1.2.3; }",
            "../1.2.3",
        ):
            with self.subTest(version=bad_version):
                with patch.dict(latest_release.__globals__, {
                    "fetch": lambda _url: json.dumps({"version": bad_version}),
                }):
                    with self.assertRaisesRegex(ValueError, "invalid version"):
                        latest_release(self.cache)
                with self.assertRaisesRegex(ValueError, "invalid release version"):
                    snippet({"version": bad_version, "installers": {}})

    def test_skips_unsafe_filenames_and_bad_hashes_in_sha256sums(self):
        malicious_sums = "\n".join([
            f"{'a' * 64}  foo;}}location/x{{alias/etc/passwd;}}#-windows-x86_64-installer.exe",
            f"{'a' * 64}  ../yeschoy-1.2.3-windows-x86_64-installer.exe",
            f"not-a-sha256  {WINDOWS}",
            f"{'b' * 64}  {MAC}",
        ])

        def fetch(url):
            return {
                f"{GITHUB}/latest/download/latest.json": '{"version":"1.2.3"}',
                f"{GITHUB}/download/v1.2.3/SHA256SUMS.txt": malicious_sums,
            }[url]

        with patch.dict(latest_release.__globals__, {
            "fetch": fetch,
            "attachment_size": Mock(return_value=None),
        }):
            result = latest_release(self.cache)
        self.assertNotIn("windows", result["installers"])
        self.assertEqual(
            result["installers"]["mac"],
            {"url": f"{GITHUB}/download/v1.2.3/{MAC}", "sha256": "b" * 64},
        )
        rendered = snippet(result)
        self.assertIn(
            f'location = /dl/mac {{ add_header Cache-Control "no-store" always; '
            f'add_header X-Download-Source "github" always; '
            f'return 302 {GITHUB}/download/v1.2.3/{MAC}?t=$msec; }}',
            rendered,
        )

    def test_snippet_routes_cn_to_gitee_and_overseas_to_github(self):
        rendered = snippet({
            "version": "1.2.3",
            "installers": {
                "windows": {
                    "url": f"{GITEE}/download/v1.2.3/{WINDOWS}",
                    "githubUrl": f"{GITHUB}/download/v1.2.3/{WINDOWS}",
                    "sha256": "a" * 64,
                },
            },
        })
        self.assertIn("if ($yeschoy_cn)", rendered)
        self.assertIn(f"return 302 {GITEE}/download/v1.2.3/{WINDOWS}?t=$msec;", rendered)
        self.assertIn(f"return 302 {GITHUB}/download/v1.2.3/{WINDOWS}?t=$msec;", rendered)

    def test_update_cn_cidrs_validates_networks_and_rejects_injection(self):
        updater = runpy.run_path(str(Path(__file__).with_name("update-cn-cidrs.py")))
        parse_cidrs = updater["parse_cidrs"]
        self.assertEqual(parse_cidrs("# comment\n1.0.1.0/24\n\n223.5.5.0/24\n", version=4), ["1.0.1.0/24", "223.5.5.0/24"])
        self.assertEqual(parse_cidrs("2400:3200::/32\n", version=6), ["2400:3200::/32"])
        with self.assertRaises(ValueError):
            parse_cidrs("1.0.1.0/24; } location /evil { return 200; }", version=4)
        with self.assertRaises(ValueError):
            parse_cidrs("2400:3200::/32\n", version=4)

    def test_snippet_rejects_unsafe_urls_and_platforms(self):
        for bad_release in (
            {
                "version": "1.2.3",
                "installers": {"windows": {"url": "https://evil.example/a.exe"}},
            },
            {
                "version": "1.2.3",
                "installers": {
                    "windows": {
                        "url": f"{GITHUB}/download/v1.2.3/a;}}location /x{{return 200;}}#"
                    }
                },
            },
            {
                "version": "1.2.3",
                "installers": {
                    "windows": {"url": f"{GITHUB}/download/v1.2.3/../../etc/passwd"}
                },
            },
            {
                "version": "1.2.3",
                "installers": {
                    "bad; }": {"url": f"{GITHUB}/download/v1.2.3/{WINDOWS}"}
                },
            },
            {
                "version": "1.2.3",
                "installers": {
                    "windows": {
                        "url": f"{GITEE}/download/v1.2.3/{WINDOWS}",
                        "githubUrl": "https://evil.example/a.exe",
                    }
                },
            },
        ):
            with self.subTest(release=bad_release):
                with self.assertRaises(ValueError):
                    snippet(bad_release)


class R2RoutingTest(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.cache = Path(directory.name) / ".gitee-verified.json"
        sleep = patch("time.sleep")
        self.sleep = sleep.start()
        self.addCleanup(sleep.stop)

    def fetch(self, url):
        return {
            f"{GITHUB}/latest/download/latest.json": '{"version":"1.2.3"}',
            f"{GITHUB}/download/v1.2.3/SHA256SUMS.txt": SUMS,
        }[url]

    def test_prefers_verified_r2_over_gitee_and_renders_cacheable_redirect(self):
        r2_win = f"{R2}/v1.2.3/{WINDOWS}"
        r2_mac = f"{R2}/v1.2.3/{MAC}"
        gitee_mac = f"{GITEE}/download/v1.2.3/{MAC}"

        def size(url, **_):
            if url == r2_mac:
                raise HTTPError(url, 404, "not found", None, None)
            if url.startswith(GITEE) and url != gitee_mac:
                raise AssertionError("should not probe Gitee when R2 verified")
            return 100

        def sha(url, _size, **_):
            return "a" * 64 if url == r2_win else "b" * 64

        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch,
            "attachment_size": size,
            "attachment_sha256": sha,
        }):
            release = latest_release(self.cache)

        self.assertEqual(
            release["installers"]["windows"],
            {"url": r2_win, "githubUrl": f"{GITHUB}/download/v1.2.3/{WINDOWS}", "sha256": "a" * 64},
        )
        self.assertEqual(release["installers"]["mac"]["url"], gitee_mac)

        rendered = snippet(release)
        self.assertIn(
            f'location = /dl/windows {{ add_header Cache-Control "no-store" always; '
            f'add_header X-Download-Source "r2" always; '
            f'return 302 {r2_win}; }}',
            rendered,
        )
        self.assertNotIn(f"{r2_win}?t=$msec", rendered)
        self.assertIn(f"return 302 {gitee_mac}?t=$msec;", rendered)

    def test_r2_wrong_sha256_falls_back_to_verified_gitee(self):
        r2_win = f"{R2}/v1.2.3/{WINDOWS}"
        gitee_win = f"{GITEE}/download/v1.2.3/{WINDOWS}"

        def size(url, **_):
            if url in (f"{R2}/v1.2.3/{MAC}", f"{GITEE}/download/v1.2.3/{MAC}"):
                return None
            return 100

        def sha(url, _size, **_):
            return "0" * 64 if url == r2_win else "a" * 64

        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch,
            "attachment_size": size,
            "attachment_sha256": sha,
        }):
            result = latest_release(self.cache)["installers"]

        self.assertEqual(result["windows"]["url"], gitee_win)
        self.assertEqual(result["mac"]["url"], f"{GITHUB}/download/v1.2.3/{MAC}")

    def test_transient_r2_error_keeps_verified_r2_cache(self):
        r2_win = f"{R2}/v1.2.3/{WINDOWS}"
        records = {"windows": ["1.2.3", WINDOWS, r2_win, 100, "a" * 64]}
        self.cache.write_text(json.dumps(records))

        def size(url, **_):
            if url == r2_win:
                raise HTTPError(url, 503, "unavailable", None, None)
            if url.startswith(R2) or url.startswith(GITEE):
                return None
            return 100

        with patch.dict(latest_release.__globals__, {
            "fetch": self.fetch,
            "attachment_size": size,
            "attachment_sha256": Mock(side_effect=AssertionError("unexpected download")),
        }):
            result = latest_release(self.cache)["installers"]

        self.assertEqual(result["windows"]["url"], r2_win)
        self.assertEqual(result["mac"]["url"], f"{GITHUB}/download/v1.2.3/{MAC}")


class ChangelogTest(unittest.TestCase):
    @staticmethod
    def feed(*entries):
        body = "".join(
            f'<entry><id>tag:github.com,2008:Repository/1/{tag}</id>'
            f'<updated>{updated}</updated><link rel="alternate" type="text/html" href="{href}"/>'
            f"<title>{title}</title><content type=\"html\">{escape(content)}</content></entry>"
            for tag, updated, href, title, content in entries
        )
        return f'<?xml version="1.0" encoding="UTF-8"?><feed xmlns="http://www.w3.org/2005/Atom">{body}</feed>'.encode()

    def test_keeps_only_text_blocks_from_release_html(self):
        html = (
            "<h1>YesChoy v1.2.3</h1>"
            "<blockquote><p>📅 发布日期：2026 年 12 月 18 日</p></blockquote><hr>"
            '<h2><a class="anchor" href="#x"><svg><path d="M0"></path></svg></a>🌟 更新速览</h2>'
            "<ul><li><strong>反馈入口</strong>：左侧栏 <code>反馈</code>\n 一键打开</li>"
            "<li><p>宽松列表也算一条</p></li></ul>"
            '<p>看 <a href="javascript:alert(1)">这里</a><script>alert(1)</script><img src=x onerror=alert(1)></p>'
            "<pre><code>a  b\nc</code></pre>"
        )
        releases = parse_changelog(self.feed(
            ("v1.2.3", "2026-12-18T10:00:00Z", f"{GITHUB}/tag/v1.2.3", "YesChoy 1.2.3", html),
        ))
        self.assertEqual(releases, [{
            "version": "1.2.3",
            "title": "YesChoy 1.2.3",
            "publishedAt": "2026-12-18T10:00:00Z",
            "url": f"{GITHUB}/tag/v1.2.3",
            "blocks": [
                {"kind": "h1", "runs": [["", "YesChoy v1.2.3"]]},
                {"kind": "quote", "runs": [["", "📅 发布日期：2026 年 12 月 18 日"]]},
                {"kind": "h2", "runs": [["", "🌟 更新速览"]]},
                {"kind": "li", "runs": [["b", "反馈入口"], ["", "：左侧栏 "], ["code", "反馈"], ["", " 一键打开"]]},
                {"kind": "li", "runs": [["", "宽松列表也算一条"]]},
                {"kind": "p", "runs": [["", "看 这里"]]},
                {"kind": "pre", "runs": [["code", "a  b\nc"]]},
            ],
        }])

    def test_skips_foreign_or_malformed_entries_and_requires_one(self):
        releases = parse_changelog(self.feed(
            ("x", "2026-12-18T10:00:00Z", "https://github.com/evil/repo/releases/tag/v9.9.9", "evil", "<p>x</p>"),
            ("x", "2026-12-18T10:00:00Z", f"{GITHUB}/tag/v1.2", "bad", "<p>x</p>"),
            ("x", "not a date", f"{GITHUB}/tag/v1.2.4", "ok", "plain text"),
        ))
        self.assertEqual([r["version"] for r in releases], ["1.2.4"])
        self.assertIsNone(releases[0]["publishedAt"])
        self.assertEqual(releases[0]["blocks"], [{"kind": "p", "runs": [["", "plain text"]]}])
        with self.assertRaisesRegex(ValueError, "no usable entries"):
            parse_changelog(self.feed())

    def test_changelog_failure_keeps_download_routes_and_vice_versa(self):
        main = refresh["main"]
        with TemporaryDirectory() as directory:
            root = Path(directory)
            fake = {
                "WEB_ROOT": root,
                "latest_release": Mock(return_value={"version": "1.2.3", "installers": {}}),
                "apply_snippet": Mock(),
                "changelog": Mock(side_effect=URLError("offline")),
            }
            with patch.dict(main.__globals__, fake), patch("sys.stderr", new_callable=StringIO):
                self.assertEqual(main(), 1)
                self.assertTrue((root / "api" / "latest.json").exists())
                fake["latest_release"].side_effect = URLError("offline")
                fake["changelog"].side_effect = None
                fake["changelog"].return_value = {"releases": []}
                self.assertEqual(main(), 1)
                self.assertEqual(json.loads((root / "api" / "changelog.json").read_text()), {"releases": []})


if __name__ == "__main__":
    unittest.main()
