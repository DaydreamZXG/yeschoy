"""Mirror the already published GitHub release to the public Gitee repository."""

import base64
from itertools import count
import json
import os
from pathlib import Path
import subprocess
import sys

REPO = "kevincatcat/yeschoy"
API = f"https://gitee.com/api/v5/repos/{REPO}/releases"
MAX_ATTACHMENT_BYTES = 100_000_000


def request(path, *, args=(), data=None, timeout=30):
    return json.loads(
        subprocess.check_output(
            ["curl", "--disable", "--fail", "--silent", "--show-error", "--max-time", str(timeout),
             *args, f"{API}{path}"],
            input=data,
        )
    )


def push_refs(tag, token):
    owner = REPO.split("/", 1)[0].encode()
    credentials = base64.b64encode(owner + b":" + token).decode()
    ref = f"refs/tags/{tag}"
    subprocess.run(
        ["git", "push", f"https://gitee.com/{REPO}.git",
         "refs/remotes/origin/main:refs/heads/main", f"{ref}:{ref}"],
        env={
            **os.environ,
            "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": "http.https://gitee.com/.extraHeader",
            "GIT_CONFIG_VALUE_0": f"Authorization: Basic {credentials}",
            "GIT_TERMINAL_PROMPT": "0",
        },
        check=True,
    )
    return subprocess.check_output(["git", "rev-parse", f"{ref}^{{commit}}"], text=True).strip()


def mirror(tag, directory, token):
    manifest = json.loads((directory / "latest.json").read_text())
    if tag != f"v{manifest['version']}":
        raise ValueError("Release tag does not match latest.json")
    commit = push_refs(tag, token)

    def read(path):
        return request(path, args=("--header", "@-"), data=b"Authorization: Bearer " + token + b"\n")

    release = read(f"/tags/{tag}")
    if release is None:
        release = request(
            "",
            args=("--json", "@-"),
            data=json.dumps({
                "access_token": token.decode(),
                "tag_name": tag,
                "name": f"YesChoy {manifest['version']}",
                "body": manifest["notes"],
                "target_commitish": commit,
            }).encode(),
        )
    attachments = f"/{release['id']}/attach_files"
    existing = {}
    for page in count(1):
        items = read(f"{attachments}?per_page=100&page={page}")
        for item in items:
            existing[item["name"]] = item["size"]
        if len(items) < 100:
            break
    failed = False
    assets = ((asset.stat().st_size, asset) for asset in directory.iterdir())
    for size, asset in sorted(assets):
        if size > MAX_ATTACHMENT_BYTES:
            print(f"::warning::Skipping {asset.name}: exceeds Gitee's 100 MB attachment limit.")
        elif asset.name in existing:
            if existing[asset.name] == size:
                print(f"Already mirrored {asset.name} ({size} bytes)")
            else:
                print(f"::warning::Gitee already has {asset.name} with a different size; not adding a duplicate.")
                failed = True
        else:
            try:
                uploaded = request(
                    attachments,
                    args=("--form", "access_token=<-", "--form", f"file=@{asset}"),
                    data=token,
                    timeout=3600,
                )
                if uploaded["name"] != asset.name or uploaded["size"] != size:
                    raise ValueError("Unexpected attachment name or size")
                print(f"Mirrored {asset.name} ({size} bytes)", flush=True)
            except (subprocess.CalledProcessError, ValueError) as error:
                print(f"::warning::Could not mirror {asset.name}: {error}", file=sys.stderr)
                failed = True
    return int(failed)


if __name__ == "__main__":
    if token := os.environ.get("GITEE_TOKEN"):
        sys.exit(mirror(sys.argv[1], Path(sys.argv[2]), token.encode()))
    print("GITEE_TOKEN is not configured; skipping the Gitee mirror.")
