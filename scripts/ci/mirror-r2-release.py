"""Mirror the already published GitHub release assets to Cloudflare R2 (S3 API)."""

import copy
import json
import mimetypes
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

TAG_RE = re.compile(r"^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")
BUCKET_RE = re.compile(r"^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$")
FILENAME_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,159}$")
IMMUTABLE_CACHE = "public, max-age=2592000, immutable"
LATEST_CACHE = "no-store"


def normalize_https_url(raw, name):
    value = (raw or "").strip().rstrip("/")
    if not value.startswith("https://") or any(ch.isspace() for ch in value):
        raise ValueError(f"{name} must be an https:// URL without whitespace")
    return value


def rewrite_manifest(manifest, tag, public_url):
    if not TAG_RE.fullmatch(tag):
        raise ValueError(f"invalid release tag: {tag}")
    public_base = normalize_https_url(public_url, "R2_PUBLIC_URL")
    version = str(manifest.get("version") or "").removeprefix("v")
    if tag != f"v{version}":
        raise ValueError("Release tag does not match latest.json")
    platforms = manifest.get("platforms")
    if not isinstance(platforms, dict) or not platforms:
        raise ValueError("latest.json has no platforms")

    rewritten = copy.deepcopy(manifest)
    for platform, entry in rewritten["platforms"].items():
        if not isinstance(entry, dict) or not isinstance(entry.get("url"), str):
            raise ValueError(f"platform {platform} is missing url")
        filename = entry["url"].rsplit("/", 1)[-1]
        if not FILENAME_RE.fullmatch(filename):
            raise ValueError(f"unsafe filename in manifest for {platform}: {filename}")
        entry["url"] = f"{public_base}/releases/{tag}/{filename}"
    return rewritten


def content_type_for(filename):
    if filename.endswith(".json"):
        return "application/json; charset=utf-8"
    if filename.endswith((".txt", ".sig")):
        return "text/plain; charset=utf-8"
    guessed, _ = mimetypes.guess_type(filename)
    return guessed or "application/octet-stream"


def upload_file(local_path, bucket, key, endpoint, cache_control, env):
    destination = f"s3://{bucket}/{key}"
    subprocess.run(
        [
            "aws",
            "s3",
            "cp",
            str(local_path),
            destination,
            "--endpoint-url",
            endpoint,
            "--region",
            "auto",
            "--cache-control",
            cache_control,
            "--content-type",
            content_type_for(local_path.name),
            "--only-show-errors",
        ],
        env=env,
        check=True,
    )
    print(f"Uploaded {local_path.name} -> {key} ({local_path.stat().st_size} bytes)")


def mirror(tag, directory, *, endpoint, bucket, public_url, access_key, secret_key):
    if not TAG_RE.fullmatch(tag):
        raise ValueError(f"invalid release tag: {tag}")
    endpoint = normalize_https_url(endpoint, "R2_ENDPOINT")
    public_url = normalize_https_url(public_url, "R2_PUBLIC_URL")
    if not BUCKET_RE.fullmatch(bucket or ""):
        raise ValueError(f"invalid R2 bucket name: {bucket}")
    if not access_key or not secret_key:
        raise ValueError("R2 credentials are required")

    manifest_path = directory / "latest.json"
    sums_path = directory / "SHA256SUMS.txt"
    if not manifest_path.is_file() or not sums_path.is_file():
        raise ValueError("release directory must contain latest.json and SHA256SUMS.txt")

    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    r2_manifest = rewrite_manifest(manifest, tag, public_url)

    aws_env = {
        **os.environ,
        "AWS_ACCESS_KEY_ID": access_key,
        "AWS_SECRET_ACCESS_KEY": secret_key,
        "AWS_DEFAULT_REGION": "auto",
        "AWS_EC2_METADATA_DISABLED": "true",
    }

    # 先上传不可变版本目录的所有安装包和签名，最后再切 latest 指针，避免读到半拉子清单。
    assets = sorted(
        (asset for asset in directory.iterdir() if asset.is_file() and asset.name != "latest.json"),
        key=lambda path: path.name,
    )
    for asset in assets:
        if not FILENAME_RE.fullmatch(asset.name):
            raise ValueError(f"unsafe asset filename: {asset.name}")
        upload_file(asset, bucket, f"releases/{tag}/{asset.name}", endpoint, IMMUTABLE_CACHE, aws_env)

    with tempfile.TemporaryDirectory(prefix="yeschoy-r2-") as tmp:
        rewritten_manifest = Path(tmp) / "latest.json"
        rewritten_manifest.write_text(
            json.dumps(r2_manifest, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )
        upload_file(
            rewritten_manifest,
            bucket,
            f"releases/{tag}/latest.json",
            endpoint,
            IMMUTABLE_CACHE,
            aws_env,
        )
        upload_file(
            sums_path,
            bucket,
            "releases/latest/SHA256SUMS.txt",
            endpoint,
            LATEST_CACHE,
            aws_env,
        )
        upload_file(
            rewritten_manifest,
            bucket,
            "releases/latest/latest.json",
            endpoint,
            LATEST_CACHE,
            aws_env,
        )


def main():
    if len(sys.argv) != 3:
        sys.exit(f"usage: {sys.argv[0]} <tag> <release-dir>")
    mirror(
        sys.argv[1],
        Path(sys.argv[2]),
        endpoint=os.environ.get("R2_ENDPOINT", ""),
        bucket=os.environ.get("R2_BUCKET", ""),
        public_url=os.environ.get("R2_PUBLIC_URL", ""),
        access_key=os.environ.get("R2_ACCESS_KEY_ID", ""),
        secret_key=os.environ.get("R2_SECRET_ACCESS_KEY", ""),
    )


if __name__ == "__main__":
    main()
