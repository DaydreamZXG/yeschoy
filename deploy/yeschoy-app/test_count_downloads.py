import gzip
import json
import os
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest


counter = runpy.run_path(str(Path(__file__).with_name("count-downloads.py")))
run = counter["run"]
StateError = counter["StateError"]
UA = '"Mozilla/5.0 (Windows NT 10.0; Win64; x64)"'


def dl(msec, uri, method="GET", status=302, agent=UA):
    return f"{msec} {method} {status} {uri} {agent}\n"


class CountDownloadsTest(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.state = root / "state" / "downloads.json"
        self.log = root / "yeschoy_app_dl.log"
        self.output = root / "api" / "downloads.json"

    def append(self, text, path=None):
        with open(path or self.log, "a") as handle:
            handle.write(text)

    def count(self, backfill=(), now=2_000_000_000):
        added = run(self.state, self.log, self.output, backfill, now=now)
        return json.loads(self.output.read_text()), added

    def test_counts_each_get_redirect_and_skips_head_bots_and_unknown_paths(self):
        self.append(
            dl(1.0, "/dl/windows")
            + dl(1.1, "/dl/windows")
            + dl(1.2, "/dl/mac")
            + dl(1.3, "/dl/linux-deb")
            + dl(1.4, "/dl/mac", method="HEAD")
            + dl(1.5, "/dl/mac", agent='"Googlebot/2.1"')
            + dl(1.6, "/dl/freebsd")
            + dl(1.7, "/dl/linux", status=404)
            + "garbage line\n"
        )
        summary, _ = self.count()
        self.assertEqual(summary["total"], 4)
        self.assertEqual(summary["platforms"], {"windows": 2, "mac": 1, "linux": 0, "linux-deb": 1})
        self.assertEqual(summary["updatedAt"], "2033-05-18T03:33:20Z")
        self.assertEqual(os.stat(self.output).st_mode & 0o777, 0o644)
        self.assertEqual(os.stat(self.state).st_mode & 0o777, 0o600)

    def test_only_new_complete_lines_are_counted_across_runs(self):
        self.append(dl(1.0, "/dl/windows") + "2.0 GET 302 /dl/m")
        self.assertEqual(self.count()[0]["total"], 1)
        self.assertEqual(self.count()[0]["total"], 1)
        self.append('ac "x"\n' + dl(3.0, "/dl/linux"))
        summary, _ = self.count()
        self.assertEqual(summary["platforms"], {"windows": 1, "mac": 1, "linux": 1, "linux-deb": 0})

    def test_finishes_rotated_file_then_reads_new_one_from_start(self):
        self.append(dl(1.0, "/dl/windows"))
        self.count()
        self.append(dl(2.0, "/dl/mac"))
        self.log.rename(f"{self.log}.1")
        self.append(dl(3.0, "/dl/linux"))
        summary, _ = self.count()
        self.assertEqual(summary["platforms"], {"windows": 1, "mac": 1, "linux": 1, "linux-deb": 0})

    def test_truncated_log_restarts_from_beginning(self):
        self.append(dl(1.0, "/dl/windows") + dl(1.1, "/dl/windows"))
        self.count()
        self.log.write_text(dl(2.0, "/dl/mac"))
        self.assertEqual(self.count()[0]["total"], 3)

    def test_missing_log_keeps_counts(self):
        self.assertEqual(self.count()[0]["total"], 0)

    def test_corrupt_state_fails_instead_of_starting_over(self):
        self.state.parent.mkdir(parents=True)
        self.state.write_text('{"counts": {"windows": -1}}')
        with self.assertRaises(StateError):
            self.count()
        self.assertFalse(self.output.exists())

    def test_backfill_counts_history_before_dedicated_log_once(self):
        # 专用日志从 2026-12-19 10:00:00 +08:00（1797645600）开始记录
        self.append(dl(1797645600.5, "/dl/windows"))
        history = Path(self.log.parent, "access.log.2.gz")
        lines = [
            '1.2.3.4 - - [19/Dec/2026:09:59:59 +0800] "GET /dl/mac HTTP/2.0" 302 145 "-" "Mozilla/5.0"',
            '1.2.3.4 - - [18/Dec/2026:08:00:00 +0800] "GET /dl/windows?x=1 HTTP/1.1" 302 145 "-" "Mozilla/5.0"',
            '1.2.3.4 - - [18/Dec/2026:08:00:00 +0800] "HEAD /dl/windows HTTP/1.1" 302 0 "-" "curl/8"',
            '1.2.3.4 - - [18/Dec/2026:08:00:00 +0800] "GET /dl/mac HTTP/1.1" 302 0 "-" "bingbot/2.0"',
            '1.2.3.4 - - [18/Dec/2026:08:00:00 +0800] "GET / HTTP/1.1" 200 900 "-" "Mozilla/5.0"',
            # 专用日志开始之后的同一次下载已经数过，不能再算
            '1.2.3.4 - - [19/Dec/2026:10:00:00 +0800] "GET /dl/windows HTTP/2.0" 302 145 "-" "Mozilla/5.0"',
        ]
        with gzip.open(history, "wt") as handle:
            handle.write("\n".join(lines) + "\n")
        summary, added = self.count(backfill=[str(history)])
        self.assertEqual(added, {"windows": 1, "mac": 1, "linux": 0, "linux-deb": 0})
        self.assertEqual(summary["platforms"], {"windows": 2, "mac": 1, "linux": 0, "linux-deb": 0})
        with self.assertRaises(StateError):
            self.count(backfill=[str(history)])
        self.assertEqual(self.count()[0]["total"], 3)

    def test_backfill_before_any_dedicated_log_uses_now_as_cutoff(self):
        history = Path(self.log.parent, "access.log")
        history.write_text(
            '1.2.3.4 - - [18/Dec/2026:08:00:00 +0000] "GET /dl/linux HTTP/1.1" 302 1 "-" "Mozilla/5.0"\n'
            '1.2.3.4 - - [18/Dec/2026:09:00:00 +0000] "GET /dl/linux HTTP/1.1" 302 1 "-" "Mozilla/5.0"\n'
        )
        _, added = self.count(backfill=[str(history)], now=1797584400)  # 2026-12-18 09:00:00Z
        self.assertEqual(added["linux"], 1)


if __name__ == "__main__":
    unittest.main()
