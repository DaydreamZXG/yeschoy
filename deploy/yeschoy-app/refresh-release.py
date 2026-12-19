#!/usr/bin/env python3
"""每 10 分钟跑一次：读 GitHub 上最新 Release，生成 /api/latest、/dl/* 的跳转和 /api/changelog。

latest.json 给出版本号，再读那个版本的 SHA256SUMS.txt 拿安装包文件名。
只在内容变了时才写文件、重载 nginx。
"""
import errno
import hashlib
from html.parser import HTMLParser
from http.client import HTTPException, IncompleteRead
import json
import pathlib
import re
import socket
import ssl
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError, URLError
import urllib.request
import xml.etree.ElementTree as ElementTree

REPO = "DaydreamZXG/yeschoy"
RELEASES_PAGE = f"https://github.com/{REPO}/releases/latest"
R2_BASE = "https://dl.yeschoy.app/releases"
GITEE_REPO = "kevincatcat/yeschoy"
WEB_ROOT = pathlib.Path("/var/www/yeschoy-app")
VERIFIED_CACHE = WEB_ROOT / "api" / ".gitee-verified.json"
SNIPPET = pathlib.Path("/etc/nginx/snippets/yeschoy-app-dl.conf")
# releases.atom 是公开的订阅地址，不是 API，不受 API 速率限制；带最近 10 个版本的正文。
RELEASES_FEED = f"https://github.com/{REPO}/releases.atom"
RELEASE_TAG_URL_RE = re.compile(
    rf"^https://github\.com/{re.escape(REPO)}/releases/tag/v((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))$"
)
ATOM = "{http://www.w3.org/2005/Atom}"
TIMESTAMP_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$")
MAX_FEED_BYTES = 4 * 1024 * 1024
MAX_RELEASES = 10
MAX_BLOCKS = 200
MAX_BLOCK_CHARS = 2000
INSTALLER = {
    "windows": re.compile(r"-windows-x86_64-installer\.exe$"),
    "mac": re.compile(r"-macos-universal-installer\.dmg$"),
    "linux": re.compile(r"-linux-x86_64\.AppImage$"),
    "linux-deb": re.compile(r"-linux-x86_64\.deb$"),
}
VERSION_RE = re.compile(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")
SHA256_RE = re.compile(r"^[0-9a-fA-F]{64}$")
FILENAME_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,159}$")
SAFE_DOWNLOAD_URL_RE = re.compile(
    r"^https://(dl\.yeschoy\.app|github\.com|gitee\.com)/[A-Za-z0-9._/-]+$"
)


def fetch(url):
    request = urllib.request.Request(url, headers={"User-Agent": "yeschoy.app"})
    with urllib.request.urlopen(request, timeout=20) as response:
        return response.read().decode()


class HeadRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        redirect = super().redirect_request(req, fp, code, msg, headers, newurl)
        if redirect is not None:
            redirect.method = req.get_method()
        return redirect


def attachment_size(url, *, timeout=5):
    request = urllib.request.Request(url, method="HEAD", headers={"User-Agent": "yeschoy.app"})
    opener = urllib.request.build_opener(HeadRedirectHandler())
    with opener.open(request, timeout=timeout) as response:
        if response.status != 200 or response.headers.get_content_type() == "text/html":
            return None
        size = int(response.headers.get("Content-Length", "0"))
        return size if size > 0 else None


def is_transient_gitee_error(error):
    if isinstance(error, HTTPError):
        return error.code == 429 or 500 <= error.code < 600
    if isinstance(error, URLError):
        error = error.reason
    if isinstance(error, socket.gaierror):
        return error.errno == socket.EAI_AGAIN
    return isinstance(error, (TimeoutError, ConnectionError, ssl.SSLError, IncompleteRead)) or (
        isinstance(error, OSError) and error.errno in {
            errno.ENETDOWN, errno.ENETUNREACH, errno.EHOSTUNREACH,
        }
    )


def gitee_request(operation, *args, **kwargs):
    for attempt in range(3):
        try:
            return operation(*args, **kwargs)
        except (OSError, HTTPException) as error:
            if attempt == 2 or not is_transient_gitee_error(error):
                raise
            time.sleep(2 ** attempt)


def attachment_sha256(url, size, *, deadline=None):
    request = urllib.request.Request(url, headers={"User-Agent": "yeschoy.app"})
    digest = hashlib.sha256()
    if deadline is None:
        deadline = time.monotonic() + 120
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError("download exceeded verification deadline")
    received = 0
    with urllib.request.urlopen(request, timeout=min(25, remaining)) as response:
        if response.status != 200:
            raise ValueError(f"unexpected download status {response.status}")
        while chunk := response.read1(1024 * 1024):
            received += len(chunk)
            if received > size:
                raise ValueError("download exceeded expected size")
            if time.monotonic() > deadline:
                raise TimeoutError("download exceeded verification deadline")
            digest.update(chunk)
    if received != size:
        raise ValueError("download size does not match HEAD")
    return digest.hexdigest()


def read_verified_cache(path):
    try:
        records = json.loads(path.read_text())
        if not isinstance(records, dict):
            raise ValueError("expected an object")
        return records
    except FileNotFoundError:
        return {}
    except (OSError, ValueError) as error:
        print(f"refresh-release: could not read Gitee verification cache: {error}", file=sys.stderr)
        return {}


def write_verified_cache(path, records):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as output:
        temp = pathlib.Path(output.name)
        try:
            json.dump(records, output)
            output.close()
            temp.replace(path)
        finally:
            temp.unlink(missing_ok=True)


def mirror_candidates(version, filename):
    candidates = []
    if R2_BASE:
        candidates.append(("R2", f"{R2_BASE.rstrip('/')}/v{version}/{filename}"))
    candidates.append(
        ("Gitee", f"https://gitee.com/{GITEE_REPO}/releases/download/v{version}/{filename}")
    )
    return candidates


def prefer_mirror_installers(version, installers, cache_path):
    previous = read_verified_cache(cache_path)
    verified = {}
    for platform, installer in installers.items():
        filename = installer["url"].rsplit("/", 1)[-1]
        expected = installer["sha256"].lower()
        cached = previous.get(platform)
        candidates = mirror_candidates(version, filename)
        try:
            size = attachment_size(installer["url"])
            if size is None:
                raise ValueError("GitHub attachment size unavailable")
        except (OSError, ValueError, HTTPException) as error:
            reason = str(error) or type(error).__name__
            if (
                isinstance(cached, list)
                and len(cached) == 5
                and cached[0] == version
                and cached[1] == filename
                and any(cached[2] == url for _, url in candidates)
                and cached[4] == expected
            ):
                verified[platform] = cached
            print(f"refresh-release: GitHub {filename}: {reason}; using GitHub", file=sys.stderr)
            continue

        selected = None
        for label, mirror in candidates:
            identity = [version, filename, mirror]
            record = [*identity, size, expected]
            try:
                mirror_size = gitee_request(attachment_size, mirror, timeout=12)
                if mirror_size is None:
                    raise ValueError(f"{label} attachment size unavailable")
                if mirror_size != size:
                    raise ValueError("attachment size mismatch")
                if cached != record and gitee_request(
                    attachment_sha256, mirror, size, deadline=time.monotonic() + 120,
                ) != expected:
                    raise ValueError("SHA-256 mismatch")
                selected = (mirror, record)
                break
            except (OSError, ValueError, HTTPException) as error:
                reason = str(error) or type(error).__name__
                if cached == record and is_transient_gitee_error(error):
                    print(
                        f"refresh-release: {label} {filename}: {reason}; keeping verified mirror",
                        file=sys.stderr,
                    )
                    selected = (mirror, record)
                    break
                fallback = "trying next mirror" if mirror != candidates[-1][1] else "using GitHub"
                print(
                    f"refresh-release: {label} {filename}: {reason}; {fallback}",
                    file=sys.stderr,
                )
        if selected is not None:
            mirror, record = selected
            installer["githubUrl"] = installer["url"]
            installer["url"] = mirror
            verified[platform] = record
    if verified != previous:
        try:
            write_verified_cache(cache_path, verified)
        except OSError as error:
            print(f"refresh-release: could not save mirror verification cache: {error}", file=sys.stderr)


def latest_release(cache_path=VERIFIED_CACHE):
    manifest = json.loads(fetch(f"{RELEASES_PAGE}/download/latest.json"))
    version = str(manifest.get("version") or "").removeprefix("v")
    if not VERSION_RE.fullmatch(version):
        raise ValueError("latest.json has invalid version")
    base = f"https://github.com/{REPO}/releases/download/v{version}"
    files = [line.split() for line in fetch(f"{base}/SHA256SUMS.txt").splitlines()]
    installers = {}
    for platform, pattern in INSTALLER.items():
        for parts in files:
            if (
                len(parts) == 2
                and SHA256_RE.fullmatch(parts[0])
                and FILENAME_RE.fullmatch(parts[1])
                and pattern.search(parts[1])
            ):
                installers[platform] = {
                    "url": f"{base}/{parts[1]}",
                    "sha256": parts[0].lower(),
                }
                break
    prefer_mirror_installers(version, installers, cache_path)
    return {
        "version": version,
        "publishedAt": manifest.get("pub_date"),
        "notes": manifest.get("notes", ""),
        "page": f"https://github.com/{REPO}/releases/tag/v{version}",
        "installers": installers,
    }


def validate_download_url(url, platform):
    if not SAFE_DOWNLOAD_URL_RE.fullmatch(url) or ".." in url:
        raise ValueError(f"unsafe installer url for {platform}")
    return url


def snippet(release):
    version = str(release.get("version") or "")
    if not VERSION_RE.fullmatch(version):
        raise ValueError("invalid release version")
    lines = [f"# 由 refresh-release.py 生成：v{version}"]
    for platform, item in release["installers"].items():
        if platform not in INSTALLER:
            raise ValueError(f"unexpected platform: {platform}")
        url = validate_download_url(str(item.get("url") or ""), platform)
        github_raw = item.get("githubUrl")
        github_url = validate_download_url(str(github_raw), platform) if github_raw else None
        if url.startswith("https://dl.yeschoy.app/"):
            # R2 版本化对象路径不可变，不附带 ?t=$msec 以最大化命中 Cloudflare 边缘缓存。
            lines.append(
                f"location = /dl/{platform} {{ "
                f"add_header Cache-Control \"no-store\" always; "
                f"add_header X-Download-Source \"r2\" always; "
                f"return 302 {url}; }}"
            )
        elif github_url and github_url != url:
            lines.append(
                f"location = /dl/{platform} {{ "
                f"add_header Cache-Control \"no-store\" always; "
                f"if ($yeschoy_cn) {{ add_header Cache-Control \"no-store\" always; add_header X-Download-Source \"gitee\" always; return 302 {url}?t=$msec; }} "
                f"add_header X-Download-Source \"github\" always; "
                f"return 302 {github_url}?t=$msec; }}"
            )
        else:
            lines.append(
                f"location = /dl/{platform} {{ "
                f"add_header Cache-Control \"no-store\" always; "
                f"add_header X-Download-Source \"github\" always; "
                f"return 302 {url}?t=$msec; }}"
            )
    return "\n".join(lines) + "\n"


def write_if_changed(path, text):
    if path.exists() and path.read_text() == text:
        return False
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return True


def apply_snippet(text):
    """换上新跳转并重载 nginx；失败就换回旧的，下次照样重试。"""
    old = SNIPPET.read_text() if SNIPPET.exists() else None
    if not write_if_changed(SNIPPET, text):
        return
    try:
        subprocess.run(["nginx", "-t", "-q"], check=True)
        subprocess.run(["systemctl", "reload", "nginx"], check=True)
    except Exception:
        if old is None:
            SNIPPET.unlink()
        else:
            SNIPPET.write_text(old)
        raise


class ReleaseNotesParser(HTMLParser):
    """把 GitHub 渲染好的发布说明 HTML 收成只有文字的块，页面用 textContent 摆出来。

    不保留任何标签、属性和链接，所以订阅里混进什么 HTML 都到不了页面上。
    """

    BLOCKS = {
        "h1": "h1", "h2": "h2", "h3": "h3", "h4": "h3", "h5": "h3", "h6": "h3",
        "p": "p", "li": "li", "pre": "pre",
    }
    INLINE = {"strong": "b", "b": "b", "code": "code"}
    SKIPPED = {"script", "style", "template", "svg", "noscript", "iframe", "object"}

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.blocks = []
        self.kind = None
        self.runs = []
        self.styles = []
        self.skipping = 0
        self.quotes = 0

    def handle_starttag(self, tag, attrs):
        if tag in self.SKIPPED:
            self.skipping += 1
        elif tag == "blockquote":
            self.flush()
            self.quotes += 1
        elif tag in self.BLOCKS:
            # 宽松列表的 <li><p>…</p></li> 仍算一条列表项
            if tag == "p" and self.kind == "li":
                return
            self.flush()
            self.kind = self.BLOCKS[tag]
        elif tag == "br":
            self.handle_data("\n")
        elif tag in self.INLINE:
            self.styles.append(self.INLINE[tag])

    def handle_endtag(self, tag):
        if tag in self.SKIPPED:
            self.skipping = max(0, self.skipping - 1)
        elif tag == "blockquote":
            self.flush()
            self.quotes = max(0, self.quotes - 1)
        elif tag in self.BLOCKS:
            if tag == "p" and self.kind == "li":
                return
            self.flush()
        elif tag in self.INLINE and self.INLINE[tag] in self.styles:
            self.styles.reverse()
            self.styles.remove(self.INLINE[tag])
            self.styles.reverse()

    def handle_data(self, data):
        if self.skipping:
            return
        if self.kind is None:
            if not data.strip():
                return
            self.kind = "p"
        if self.kind != "pre":
            data = re.sub(r"\s+", " ", data)
        style = "code" if "code" in self.styles or self.kind == "pre" else "b" if "b" in self.styles else ""
        if self.runs and self.runs[-1][0] == style:
            self.runs[-1][1] += data
        else:
            self.runs.append([style, data])

    def flush(self):
        kind, runs = self.kind, self.runs
        self.kind, self.runs = None, []
        if kind is None:
            return
        if kind != "pre" and runs:
            runs[0][1] = runs[0][1].lstrip()
            runs[-1][1] = runs[-1][1].rstrip()
        runs = [run for run in runs if run[1]]
        if not runs or len(self.blocks) >= MAX_BLOCKS:
            return
        budget = MAX_BLOCK_CHARS
        kept = []
        for style, text in runs:
            if budget <= 0:
                break
            kept.append([style, text[:budget]])
            budget -= len(text)
        if kind == "p" and self.quotes:
            kind = "quote"
        self.blocks.append({"kind": kind, "runs": kept})

    def close(self):
        super().close()
        self.flush()


def release_blocks(html):
    parser = ReleaseNotesParser()
    parser.feed(html)
    parser.close()
    return parser.blocks


def parse_changelog(feed):
    root = ElementTree.fromstring(feed)
    releases = []
    for entry in root.findall(f"{ATOM}entry"):
        link = entry.find(f"{ATOM}link")
        match = RELEASE_TAG_URL_RE.fullmatch((link.get("href") if link is not None else "") or "")
        if not match:
            continue
        updated = (entry.findtext(f"{ATOM}updated") or "").strip()
        releases.append({
            "version": match.group(1),
            "title": (entry.findtext(f"{ATOM}title") or "").strip()[:160],
            "publishedAt": updated if TIMESTAMP_RE.fullmatch(updated) else None,
            "url": match.group(0),
            "blocks": release_blocks(entry.findtext(f"{ATOM}content") or ""),
        })
        if len(releases) == MAX_RELEASES:
            break
    if not releases:
        raise ValueError("releases feed has no usable entries")
    return releases


def fetch_feed(url):
    request = urllib.request.Request(url, headers={"User-Agent": "yeschoy.app"})
    with urllib.request.urlopen(request, timeout=20) as response:
        body = response.read(MAX_FEED_BYTES + 1)
    if len(body) > MAX_FEED_BYTES:
        raise ValueError("releases feed is too large")
    return body


def changelog():
    return {"releases": parse_changelog(fetch_feed(RELEASES_FEED))}


def main():
    failed = False
    try:
        release = latest_release()
        apply_snippet(snippet(release))
        write_if_changed(WEB_ROOT / "api" / "latest.json", json.dumps(release, ensure_ascii=False))
    except Exception as error:  # 读不到就保留上一次的结果
        print(f"refresh-release: {error}", file=sys.stderr)
        failed = True
    # 更新日志和下载跳转互不牵连：哪边读不到都保留哪边上一次的结果。
    try:
        write_if_changed(WEB_ROOT / "api" / "changelog.json", json.dumps(changelog(), ensure_ascii=False))
    except Exception as error:
        print(f"refresh-release: changelog: {error}", file=sys.stderr)
        failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
