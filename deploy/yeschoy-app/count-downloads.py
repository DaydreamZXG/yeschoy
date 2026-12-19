#!/usr/bin/env python3
"""每 10 分钟跑一次：数 /dl/* 的下载跳转，写出公开的 /api/downloads。

nginx 把 /dl/ 的请求单独记进 DL_LOG（格式是 nginx.conf 里的 yeschoy_dl）。
这里记住上次读到哪个文件（inode）的哪个位置，每次只读新增的完整行：
logrotate 把文件改名成 .1 之后，先把旧文件剩下的读完，再从新文件开头读。
每一次 GET 跳转都算一次下载，HEAD 和明显的爬虫不算。

累计数存在 STATE（不公开，坏了就报错退出，绝不从 0 重新数）；
对外只写总数和分平台数。

  --backfill <access.log[.gz]>...  从全站访问日志补上专用日志启用之前的下载，只能做一次。
"""
import argparse
from datetime import datetime, timezone
import fcntl
import gzip
import json
import math
import os
import pathlib
import re
import sys
import tempfile
import time

WEB_ROOT = pathlib.Path("/var/www/yeschoy-app")
OUTPUT = WEB_ROOT / "api" / "downloads.json"
STATE = pathlib.Path("/var/lib/yeschoy-app/downloads.json")
DL_LOG = pathlib.Path("/var/log/nginx/yeschoy_app_dl.log")
PLATFORMS = ("windows", "mac", "linux", "linux-deb")
BOT_RE = re.compile(r"bot|spider|crawl|slurp|preview|facebookexternalhit|headless", re.I)
# yeschoy_dl：$msec $request_method $status $uri "$http_user_agent"
DL_LINE_RE = re.compile(r'^(\d+(?:\.\d+)?) (\S+) (\d{3}) (\S+) "(.*)"$')
# nginx 默认的 combined 格式
COMBINED_RE = re.compile(
    r'^\S+ \S+ \S+ \[([^\]]+)\] "(\S+) (\S+)[^"]*" (\d{3}) \S+ "[^"]*" "([^"]*)"'
)


class StateError(Exception):
    pass


def empty_state():
    return {
        "counts": {platform: 0 for platform in PLATFORMS},
        "inode": None,
        "offset": 0,
        "firstSeen": None,
        "backfilled": False,
    }


def load_state(path):
    try:
        state = json.loads(path.read_text())
    except FileNotFoundError:
        return empty_state()
    except (OSError, ValueError) as error:
        raise StateError(f"cannot read {path}: {error}") from error
    counts = state.get("counts") if isinstance(state, dict) else None
    if (
        not isinstance(counts, dict)
        or set(counts) != set(PLATFORMS)
        or not all(type(value) is int and value >= 0 for value in counts.values())
        or not (state.get("inode") is None or type(state.get("inode")) is int)
        or type(state.get("offset")) is not int
        or state["offset"] < 0
        or not (state.get("firstSeen") is None or isinstance(state.get("firstSeen"), (int, float)))
        or type(state.get("backfilled")) is not bool
    ):
        raise StateError(f"unexpected content in {path}")
    return state


def download_platform(method, status, uri, agent):
    if method != "GET" or status != "302" or not uri.startswith("/dl/"):
        return None
    platform = uri.split("?", 1)[0][len("/dl/"):]
    if platform not in PLATFORMS or BOT_RE.search(agent):
        return None
    return platform


def read_complete_lines(path, offset):
    with open(path, "rb") as handle:
        handle.seek(offset)
        data = handle.read()
    end = data.rfind(b"\n") + 1
    return data[:end], offset + end


def unread_log(state, log):
    """返回还没数过的完整行，并把读取位置记进 state。"""
    try:
        current = os.stat(log)
    except FileNotFoundError:
        return b""
    chunks = []
    offset = state["offset"]
    if state["inode"] is not None and state["inode"] != current.st_ino:
        rotated = pathlib.Path(f"{log}.1")
        try:
            if os.stat(rotated).st_ino == state["inode"]:
                chunks.append(read_complete_lines(rotated, offset)[0])
        except FileNotFoundError:
            pass
        offset = 0
    elif current.st_size < offset:
        offset = 0
    data, offset = read_complete_lines(log, offset)
    chunks.append(data)
    state["inode"] = current.st_ino
    state["offset"] = offset
    return b"".join(chunks)


def ingest(state, log):
    for raw in unread_log(state, log).decode("utf-8", "replace").splitlines():
        match = DL_LINE_RE.match(raw)
        if not match:
            continue
        msec, method, status, uri, agent = match.groups()
        if state["firstSeen"] is None:
            state["firstSeen"] = float(msec)
        platform = download_platform(method, status, uri, agent)
        if platform:
            state["counts"][platform] += 1


def backfill(state, files, now):
    if state["backfilled"]:
        raise StateError("history was already backfilled")
    # 专用日志开始记录之后的下载已经数过了，全站日志里只补那之前的。
    # 全站日志只精确到秒，和第一条专用日志同一秒的那几次算在专用日志里。
    cutoff = math.floor(state["firstSeen"] if state["firstSeen"] is not None else now)
    added = {platform: 0 for platform in PLATFORMS}
    for name in files:
        opener = gzip.open if str(name).endswith(".gz") else open
        with opener(name, "rt", encoding="utf-8", errors="replace") as handle:
            for raw in handle:
                match = COMBINED_RE.match(raw)
                if not match:
                    continue
                stamp, method, uri, status, agent = match.groups()
                try:
                    when = datetime.strptime(stamp, "%d/%b/%Y:%H:%M:%S %z").timestamp()
                except ValueError:
                    continue
                platform = download_platform(method, status, uri, agent)
                if platform and when < cutoff:
                    added[platform] += 1
    for platform, value in added.items():
        state["counts"][platform] += value
    state["backfilled"] = True
    return added


def public_summary(state, now):
    counts = dict(state["counts"])
    return {
        "total": sum(counts.values()),
        "platforms": counts,
        "updatedAt": datetime.fromtimestamp(now, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }


def atomic_write(path, text, mode):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as output:
        temp = pathlib.Path(output.name)
        try:
            output.write(text)
            output.flush()
            os.fsync(output.fileno())
            output.close()
            os.chmod(temp, mode)
            temp.replace(path)
        finally:
            temp.unlink(missing_ok=True)


def run(state_path, log, output, backfill_files=(), now=None):
    now = time.time() if now is None else now
    state_path.parent.mkdir(parents=True, exist_ok=True)
    with open(state_path.with_suffix(".lock"), "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        state = load_state(state_path)
        ingest(state, log)
        added = backfill(state, backfill_files, now) if backfill_files else None
        atomic_write(state_path, json.dumps(state), 0o600)
        atomic_write(output, json.dumps(public_summary(state, now)), 0o644)
    return added


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--backfill", nargs="+", metavar="ACCESS_LOG", default=())
    args = parser.parse_args(argv)
    added = run(STATE, DL_LOG, OUTPUT, args.backfill)
    if added is not None:
        print(f"count-downloads: backfilled {json.dumps(added)}")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        print(f"count-downloads: {error}", file=sys.stderr)
        sys.exit(1)
