#!/usr/bin/env python3
"""定期拉取中国大陆 IPv4/IPv6 聚合 CIDR 列表，生成 nginx geo 片段并安全重载。"""
import ipaddress
import pathlib
import subprocess
import sys
import urllib.request

SOURCES = (
    ("ipv4", "https://www.ipdeny.com/ipblocks/data/aggregated/cn-aggregated.zone", 2000),
    ("ipv6", "https://www.ipdeny.com/ipv6/ipaddresses/aggregated/cn-aggregated.zone", 500),
)
OUTPUT = pathlib.Path("/etc/nginx/snippets/yeschoy-cn-cidrs.conf")


def fetch(url):
    request = urllib.request.Request(url, headers={"User-Agent": "yeschoy.app"})
    with urllib.request.urlopen(request, timeout=20) as response:
        return response.read().decode()


def parse_cidrs(text, *, version):
    cidrs = []
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        network = ipaddress.ip_network(line, strict=True)
        if network.version != version:
            raise ValueError(f"unexpected IPv{network.version} CIDR in IPv{version} list: {line}")
        cidrs.append(str(network))
    return cidrs


def build_geo_entries(fetch_fn=fetch):
    lines = ["# 由 update-cn-cidrs.py 生成：中国大陆 IPv4/IPv6 CIDR"]
    for family, url, minimum in SOURCES:
        version = 4 if family == "ipv4" else 6
        cidrs = parse_cidrs(fetch_fn(url), version=version)
        if len(cidrs) < minimum:
            raise ValueError(f"{family} CIDR count too small: {len(cidrs)} < {minimum}")
        lines.extend(f"{cidr} 1;" for cidr in cidrs)
    return "\n".join(lines) + "\n"


def apply_cidrs(text, output=OUTPUT):
    old = output.read_text() if output.exists() else None
    if old == text:
        return False
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(text)
    try:
        subprocess.run(["nginx", "-t", "-q"], check=True)
        subprocess.run(["systemctl", "reload", "nginx"], check=True)
    except Exception:
        if old is None:
            output.unlink(missing_ok=True)
        else:
            output.write_text(old)
        raise
    return True


def main():
    apply_cidrs(build_geo_entries())


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        print(f"update-cn-cidrs: {error}", file=sys.stderr)
        sys.exit(1)
