#!/usr/bin/env python3
"""Sync and publish verified Chinese localization packs for Claude Desktop & Codex Desktop.

Builds clean, deterministic, data-only `.zip` packs (JSON & `.strings` dictionaries only,
zero executable scripts) plus `manifest.json` and `SHA256SUMS.txt`, and optionally uploads
them to the Gitee mirror (`kevincatcat/yeschoy`, tag `l10n-packs`) and GitHub release
(`DaydreamZXG/yeschoy`, tag `l10n-packs`).

Examples:
  # Fetch latest upstream releases from GitHub and build packs into ./dist-l10n
  python3 scripts/ops/sync-l10n-packs.py --output ./dist-l10n

  # Build from local clones (offline)
  python3 scripts/ops/sync-l10n-packs.py --output ./dist-l10n \\
      --claude-dir /path/to/claude-desktop-zh-cn --claude-version 1.4.32 \\
      --codex-dir /path/to/codex-zh-CN --codex-version 0.1.2

  # Build and publish to Gitee (requires GITEE_TOKEN) and GitHub (requires `gh`)
  GITEE_TOKEN=... python3 scripts/ops/sync-l10n-packs.py --output ./dist-l10n \\
      --upload-gitee --upload-github
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import io
import json
import os
import pathlib
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from typing import Any

FIXED_ZIP_TIME = (2026, 1, 1, 0, 0, 0)
DEFAULT_RELEASE_TAG = "l10n-packs"
DEFAULT_GITEE_REPO = "kevincatcat/yeschoy"
DEFAULT_GITHUB_REPO = "DaydreamZXG/yeschoy"

CLAUDE_UPSTREAM = "javaht/claude-desktop-zh-cn"
CODEX_UPSTREAM = "xqnode/codex-zh-CN"

# Allowed data file mappings from upstream repo paths -> pack internal filenames.
CLAUDE_FILE_MAP: dict[str, tuple[str, ...]] = {
    "frontend-zh-CN.json": (
        "resources/frontend-zh-CN.json",
        "translations/zh-CN.json",
        "zh-CN.json",
    ),
    "frontend-js-zh-CN.json": (
        "resources/frontend-js-zh-CN.json",
        "translations/js-zh-CN.json",
    ),
    "desktop-zh-CN.json": (
        "resources/desktop-zh-CN.json",
        "translations/desktop-zh-CN.json",
    ),
    "desktop-extra-zh-CN.json": (
        "resources/desktop-extra-zh-CN.json",
        "translations/desktop-extra-zh-CN.json",
    ),
    "dynamic-zh-CN.json": (
        "resources/dynamic-zh-CN.json",
        "translations/dynamic-zh-CN.json",
    ),
    "statsig-zh-CN.json": (
        "resources/statsig-zh-CN.json",
        "translations/statsig-zh-CN.json",
    ),
    "frame-shell-zh-CN.json": (
        "resources/frame-shell-zh-CN.json",
        "translations/frame-shell-zh-CN.json",
    ),
    "Localizable-zh-CN.strings": (
        "resources/Localizable.strings",
        "translations/Localizable-zh-CN.strings",
        "translations/zh-CN.lproj/Localizable.strings",
    ),
}

CODEX_FILE_MAP: dict[str, tuple[str, ...]] = {
    "native-menu-zh-CN.json": (
        "resources/native-menu-zh-CN.json",
        "translations/native-menu-zh-CN.json",
        "locales/native-menu-zh-CN.json",
        "zh-CN.json",
    ),
    "main-bundle-zh-CN.json": (
        "resources/menu-hardcoded-zh-CN.json",
        "resources/main-bundle-zh-CN.json",
        "translations/main-bundle-zh-CN.json",
    ),
    "webview-zh-CN.json": (
        "resources/webview-zh-CN.json",
        "translations/webview-zh-CN.json",
    ),
    "plugins-zh-CN.json": (
        "resources/bundled-plugins-zh-CN.json",
        "resources/plugins-zh-CN.json",
        "translations/plugins-zh-CN.json",
    ),
}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def validate_data_entry(name: str, data: bytes) -> None:
    if not (name.endswith(".json") or name.endswith(".strings")):
        raise ValueError(f"Disallowed file type in localization pack: {name}")
    if ".." in name or name.startswith("/") or "\\" in name:
        raise ValueError(f"Unsafe path in localization pack: {name}")
    if name.endswith(".json"):
        json.loads(data.decode("utf-8"))
    elif data.startswith((b"\xff\xfe", b"\xfe\xff")):
        data.decode("utf-16")
    else:
        data.decode("utf-8")


def build_deterministic_zip(entries: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for name in sorted(entries):
            payload = entries[name]
            validate_data_entry(name, payload)
            info = zipfile.ZipInfo(filename=name, date_time=FIXED_ZIP_TIME)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            zf.writestr(info, payload)
    return buf.getvalue()


def collect_pack_entries(
    source_dir: pathlib.Path,
    tool_id: str,
    version: str,
    file_map: dict[str, tuple[str, ...]],
    required_keys: tuple[str, ...],
) -> dict[str, bytes]:
    entries: dict[str, bytes] = {
        "pack.json": json.dumps(
            {
                "schemaVersion": 1,
                "toolId": tool_id,
                "locale": "zh-CN",
                "version": version,
            },
            ensure_ascii=False,
            indent=2,
            sort_keys=True,
        ).encode("utf-8")
        + b"\n"
    }
    for pack_name, candidates in file_map.items():
        for rel in candidates:
            candidate = source_dir / rel
            if candidate.is_file():
                entries[pack_name] = candidate.read_bytes()
                break
    for req in required_keys:
        if req not in entries:
            raise FileNotFoundError(
                f"Required dictionary '{req}' not found for {tool_id} in {source_dir}"
            )
    return entries


def build_manifest(
    packs: list[dict[str, Any]],
    generated_at: str | None = None,
) -> dict[str, Any]:
    timestamp = generated_at or (
        dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    )
    return {
        "schemaVersion": 1,
        "generatedAt": timestamp,
        "packs": packs,
    }


def github_latest_release_tarball(repo: str) -> tuple[str, bytes]:
    api_url = f"https://api.github.com/repos/{repo}/releases/latest"
    req = urllib.request.Request(
        api_url,
        headers={
            "Accept": "application/vnd.github+json",
            "User-Agent": "YesChoy-L10n-Sync/1.0",
        },
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        release = json.loads(resp.read().decode("utf-8"))
    tag = str(release["tag_name"]).lstrip("v")
    tar_url = str(release["tarball_url"])
    tar_req = urllib.request.Request(
        tar_url, headers={"User-Agent": "YesChoy-L10n-Sync/1.0"}
    )
    with urllib.request.urlopen(tar_req, timeout=60) as resp:
        return tag, resp.read()


def extract_tarball_root(tar_bytes: bytes, dest: pathlib.Path) -> pathlib.Path:
    with tarfile.open(fileobj=io.BytesIO(tar_bytes), mode="r:gz") as tf:
        for member in tf.getmembers():
            if not member.isfile():
                continue
            parts = pathlib.PurePosixPath(member.name).parts
            if len(parts) < 2 or ".." in parts:
                continue
            rel = pathlib.Path(*parts[1:])
            out = dest / rel
            out.parent.mkdir(parents=True, exist_ok=True)
            src = tf.extractfile(member)
            if src is not None:
                out.write_bytes(src.read())
    return dest


def _gitee_request(
    url: str,
    method: str = "GET",
    data: bytes | None = None,
    headers: dict[str, str] | None = None,
) -> Any:
    req = urllib.request.Request(url, data=data, method=method, headers=headers or {})
    with urllib.request.urlopen(req, timeout=60) as resp:
        body = resp.read()
        return json.loads(body.decode("utf-8")) if body else None


def encode_multipart(field_name: str, filename: str, payload: bytes) -> tuple[bytes, str]:
    boundary = "----YesChoyL10nBoundary7MA4YWxkTrZu0gW"
    body = (
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="{field_name}"; filename="{filename}"\r\n'
        f"Content-Type: application/octet-stream\r\n\r\n"
    ).encode("utf-8") + payload + f"\r\n--{boundary}--\r\n".encode("utf-8")
    return body, f"multipart/form-data; boundary={boundary}"


def upload_to_gitee(
    repo: str,
    tag: str,
    token: str,
    files: list[pathlib.Path],
) -> None:
    owner, name = repo.split("/", 1)
    base = f"https://gitee.com/api/v5/repos/{owner}/{name}/releases"
    q_token = urllib.parse.urlencode({"access_token": token})

    # Find or create the `l10n-packs` release.
    release_id: int | None = None
    try:
        existing = _gitee_request(f"{base}/tags/{tag}?{q_token}")
        if isinstance(existing, dict) and "id" in existing:
            release_id = int(existing["id"])
    except urllib.error.HTTPError as exc:
        if exc.code != 404:
            raise

    if release_id is None:
        repo_meta = _gitee_request(
            f"https://gitee.com/api/v5/repos/{owner}/{name}?{q_token}"
        )
        default_branch = (
            repo_meta.get("default_branch")
            if isinstance(repo_meta, dict) and repo_meta.get("default_branch")
            else "main"
        )
        form = urllib.parse.urlencode(
            {
                "access_token": token,
                "tag_name": tag,
                "name": "Desktop Localization Packs (zh-CN)",
                "body": "Verified Chinese localization dictionaries for Claude Desktop and Codex Desktop.",
                "target_commitish": default_branch,
            }
        ).encode("utf-8")
        created = _gitee_request(
            base,
            method="POST",
            data=form,
            headers={"Content-Type": "application/x-www-form-urlencoded"},
        )
        release_id = int(created["id"])

    # Remove stale attachments with matching filenames so Gitee serves the new version cleanly.
    attachments = _gitee_request(f"{base}/{release_id}/attach_files?{q_token}") or []
    wanted_names = {p.name for p in files}
    for att in attachments:
        if att.get("name") in wanted_names or str(att.get("name", "")).endswith(".zip"):
            att_id = att.get("id")
            if att_id is not None:
                _gitee_request(
                    f"{base}/{release_id}/attach_files/{att_id}?{q_token}",
                    method="DELETE",
                )

    for path in files:
        body, content_type = encode_multipart("file", path.name, path.read_bytes())
        _gitee_request(
            f"{base}/{release_id}/attach_files?{q_token}",
            method="POST",
            data=body,
            headers={"Content-Type": content_type},
        )
        print(f"[gitee] uploaded {path.name}")


def upload_to_github(repo: str, tag: str, files: list[pathlib.Path]) -> None:
    check = subprocess.run(
        ["gh", "release", "view", tag, "--repo", repo],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    if check.returncode != 0:
        subprocess.run(
            [
                "gh",
                "release",
                "create",
                tag,
                "--repo",
                repo,
                "--title",
                "Desktop Localization Packs (zh-CN)",
                "--notes",
                "Verified Chinese localization dictionaries for Claude Desktop and Codex Desktop.",
            ],
            check=True,
        )
    subprocess.run(
        [
            "gh",
            "release",
            "upload",
            tag,
            "--repo",
            repo,
            "--clobber",
            *[str(p) for p in files],
        ],
        check=True,
    )
    print(f"[github] uploaded {len(files)} file(s) to {repo}@{tag}")


def build_all(args: argparse.Namespace) -> list[pathlib.Path]:
    out_dir = pathlib.Path(args.output)
    out_dir.mkdir(parents=True, exist_ok=True)
    manifest_packs: list[dict[str, Any]] = []
    produced: list[pathlib.Path] = []
    checksum_lines: list[str] = []

    with tempfile.TemporaryDirectory(prefix="yeschoy-l10n-sync-") as tmp_str:
        tmp = pathlib.Path(tmp_str)

        targets = [
            (
                "claude_desktop",
                "claude-desktop",
                CLAUDE_UPSTREAM,
                args.claude_dir,
                args.claude_version,
                CLAUDE_FILE_MAP,
                ("frontend-zh-CN.json",),
            ),
            (
                "codex_desktop",
                "codex-desktop",
                CODEX_UPSTREAM,
                args.codex_dir,
                args.codex_version,
                CODEX_FILE_MAP,
                (),
            ),
        ]

        for (
            tool_id,
            slug,
            upstream,
            local_dir,
            explicit_version,
            file_map,
            required_keys,
        ) in targets:
            if local_dir:
                src_dir = pathlib.Path(local_dir)
                version = explicit_version or "0.0.0-local"
            else:
                if args.skip_missing_remote:
                    continue
                tag, tar_bytes = github_latest_release_tarball(upstream)
                version = explicit_version or tag
                src_dir = extract_tarball_root(tar_bytes, tmp / tool_id)

            entries = collect_pack_entries(
                src_dir, tool_id, version, file_map, required_keys
            )
            zip_bytes = build_deterministic_zip(entries)
            filename = f"{slug}-zh-CN-{version}.zip"
            zip_path = out_dir / filename
            zip_path.write_bytes(zip_bytes)
            digest = sha256_bytes(zip_bytes)

            manifest_packs.append(
                {
                    "toolId": tool_id,
                    "locale": "zh-CN",
                    "version": version,
                    "filename": filename,
                    "sha256": digest,
                    "size": len(zip_bytes),
                    "sourceRepo": upstream,
                    "sourceRelease": version,
                    "license": "MIT",
                }
            )
            checksum_lines.append(f"{digest}  {filename}")
            produced.append(zip_path)

    manifest = build_manifest(manifest_packs)
    manifest_path = out_dir / "manifest.json"
    manifest_bytes = (
        json.dumps(manifest, ensure_ascii=False, indent=2).encode("utf-8") + b"\n"
    )
    manifest_path.write_bytes(manifest_bytes)
    checksum_lines.append(f"{sha256_bytes(manifest_bytes)}  manifest.json")
    produced.append(manifest_path)

    sums_path = out_dir / "SHA256SUMS.txt"
    sums_path.write_text("\n".join(checksum_lines) + "\n", encoding="utf-8")
    produced.append(sums_path)
    return produced


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", default="./dist-l10n", help="Output directory")
    parser.add_argument("--claude-dir", help="Local clone of claude-desktop-zh-cn")
    parser.add_argument("--claude-version", help="Override Claude pack version")
    parser.add_argument("--codex-dir", help="Local clone of codex-zh-CN")
    parser.add_argument("--codex-version", help="Override Codex pack version")
    parser.add_argument(
        "--skip-missing-remote",
        action="store_true",
        help="Only build packs whose local directory was specified",
    )
    parser.add_argument("--tag", default=DEFAULT_RELEASE_TAG)
    parser.add_argument("--gitee-repo", default=DEFAULT_GITEE_REPO)
    parser.add_argument("--github-repo", default=DEFAULT_GITHUB_REPO)
    parser.add_argument("--upload-gitee", action="store_true")
    parser.add_argument("--upload-github", action="store_true")
    args = parser.parse_args(argv)

    files = build_all(args)
    print(f"Built {len(files)} artifact(s) in {args.output}")

    if args.upload_gitee:
        token = os.environ.get("GITEE_TOKEN", "").strip()
        if not token:
            print("GITEE_TOKEN is required for --upload-gitee", file=sys.stderr)
            return 2
        upload_to_gitee(args.gitee_repo, args.tag, token, files)

    if args.upload_github:
        upload_to_github(args.github_repo, args.tag, files)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
