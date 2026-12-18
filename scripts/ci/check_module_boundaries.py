"""Rust workspace 分层边界检查：Cargo 依赖图、proxy 引用白名单与 crate 内部模块环。

全部 11 个领域层已经独立成 `crates/*`，跨层越界引用由 Rust 编译器直接拒绝；本脚本守住
编译器本身不检查的三件事（docs/architecture/12-open-source-restructure.md 12.3、12.8）：

1. **workspace 依赖图（`crate_problems`）**：读 `cargo metadata`，要求每个 `crates/*`
   都登记在 `CRATE_LAYERS`，只依赖 `ALLOWED` 放行的层，且一律不依赖 `tauri*`；同时要求
   应用壳 `apps/desktop/src-tauri/src/lib.rs` 里除测试模块外只有 `APP_MODULES` 登记的
   app 层模块，防止领域代码回流进应用壳。
2. **vendored `proxy/` 引用白名单（`proxy_problems`）**：`crates/yeschoy-bridges/src/`
   里只有 `claude_bridge/chat.rs`、`codex_responses_bridge.rs` 和 `proxy/` 自己可以碰
   `crate::proxy`。
3. **crate 内部模块环（`crate_cycle_problems`）**：对每个 `crates/*/src/` 统计生产代码
   模块依赖环，与 `CRATE_CYCLES` 双向核对（新增环失败，已拆掉的环不删也失败）。

用法：python3 scripts/ci/check_module_boundaries.py [--json]
"""

import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
SRC = ROOT / "apps" / "desktop" / "src-tauri" / "src"

FRAMEWORK_LAYER = "app"

_BASE = {"registry", "platform"}
ALLOWED = {
    "registry": set(),
    "platform": {"registry"},
    "net": _BASE,
    "catalog": _BASE | {"net"},
    "station": _BASE | {"net", "catalog"},
    "credentials": _BASE,
    "bridges": _BASE | {"net", "catalog", "credentials"},
    "tools": _BASE | {"net", "catalog", "credentials", "bridges"},
    "recovery": _BASE | {"catalog", "credentials", "bridges", "tools"},
    "install": _BASE | {"net", "catalog", "station", "credentials", "tools"},
    "activation": _BASE
    | {"net", "catalog", "station", "credentials", "bridges", "tools", "recovery", "install"},
    FRAMEWORK_LAYER: {
        "registry",
        "platform",
        "net",
        "catalog",
        "station",
        "credentials",
        "bridges",
        "tools",
        "recovery",
        "install",
        "activation",
    },
}

# 全部 11 个领域 crate 与层的对应；不允许存在任何分层例外。
CRATE_LAYERS = {
    "yeschoy-registry": "registry",
    "yeschoy-platform": "platform",
    "yeschoy-net": "net",
    "yeschoy-catalog": "catalog",
    "yeschoy-station": "station",
    "yeschoy-credentials": "credentials",
    "yeschoy-bridges": "bridges",
    "yeschoy-tools": "tools",
    "yeschoy-recovery": "recovery",
    "yeschoy-install": "install",
    "yeschoy-activation": "activation",
}

# 应用壳（apps/desktop/src-tauri/src/）只放 app 层模块，领域逻辑一律放在 crates/*。
APP_MODULES = frozenset(
    {
        "app_update",
        "commands",
        "data_purge",
        "deep_link",
        "feedback",
        "linux_renderer",
        "native_shell",
        "station_upstream",
        "tauri_events",
        "update_channel",
        "window_appearance",
    }
)

# 领域 crate 一律不许依赖的框架。
FORBIDDEN_IN_CRATES = ("tauri",)

# `crates/yeschoy-bridges/src/` 里允许引用 `crate::proxy` 的生产文件。
PROXY_ALLOWED_CALLERS = frozenset(
    {
        "claude_bridge/chat.rs",
        "claude_bridge/responses.rs",
        "codex_responses_bridge.rs",
    }
)

# 每个 `crates/*` 内部允许存在的模块环（双向核对，环拆掉了必须从这里删）。
CRATE_CYCLES: dict[str, frozenset[frozenset[str]]] = {
    "yeschoy-station": frozenset(
        {frozenset({"account_v2", "station_connect", "station_connect_exchange", "station_trust"})}
    ),
}


class BoundaryError(RuntimeError):
    pass


_TOKEN = re.compile(
    r"""(?P<line>//[^\n]*)
    |(?P<block>/\*)
    |(?P<raw>(?<![\w])b?r(?P<hashes>\#*)")
    |(?P<string>(?<![\w])b?")
    |(?P<char>(?<![\w])b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\}|.)|[^\\'\n])')
    |(?P<other>[^/"'br]+|.)""",
    re.S | re.X,
)
_STRING_BODY = re.compile(r'(?:[^"\\]|\\.)*"', re.S)


def _keep_lines(text: str) -> str:
    return "\n" * text.count("\n")


def blank(src: str) -> str:
    """去掉注释和字符串/字符字面量，只留换行（行号不变）。"""
    out, i, n = [], 0, len(src)
    while i < n:
        m = _TOKEN.match(src, i)
        kind = m.lastgroup if m.lastgroup != "hashes" else "raw"
        if kind == "line":
            i = m.end()
        elif kind == "block":
            depth, j = 1, m.end()
            while j < n and depth:
                if src.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif src.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            out.append(_keep_lines(src[i:j]))
            i = j
        elif m.group("raw") is not None:
            close = src.find('"' + m.group("hashes"), m.end())
            j = n if close < 0 else close + 1 + len(m.group("hashes"))
            out.append('""' + _keep_lines(src[i:j]))
            i = j
        elif kind == "string":
            body = _STRING_BODY.match(src, m.end())
            j = body.end() if body else n
            out.append('""' + _keep_lines(src[i:j]))
            i = j
        elif kind == "char":
            out.append("' '")
            i = m.end()
        else:
            out.append(m.group())
            i = m.end()
    return "".join(out)


# 只在测试里编译的条目：`cfg(test)`、`cfg(all(test, …))`，以及测试替身用的
# `cfg(any(test, feature = "test-support"))`（blank 之后字符串成了 `""`）。
_CFG_TEST = re.compile(
    r'#\[cfg\((?:test|all\(test\b[^\]]*|any\(test, feature = ""\)|all\(any\(test, feature = ""\)[^\]]*)\)\]'
)


def production(text: str) -> str:
    """去掉 `#[cfg(test)]` 标注的条目（已经过 blank）。"""
    out, i = [], 0
    for m in _CFG_TEST.finditer(text):
        if m.start() < i:
            continue
        out.append(text[i : m.start()])
        j = m.end()
        semicolon, brace = text.find(";", j), text.find("{", j)
        if brace < 0 or (0 <= semicolon < brace):
            end = len(text) if semicolon < 0 else semicolon + 1
        else:
            depth, end = 0, brace
            while end < len(text):
                if text[end] == "{":
                    depth += 1
                elif text[end] == "}":
                    depth -= 1
                    if depth == 0:
                        end += 1
                        break
                end += 1
        out.append(_keep_lines(text[m.start() : end]))
        i = end
    out.append(text[i:])
    return "".join(out)


_IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_SPACE = re.compile(r"\s*")


def _use_tree(text: str, i: int) -> tuple[list[list[str]], int]:
    segments: list[str] = []
    while True:
        i = _SPACE.match(text, i).end()
        if i < len(text) and text[i] == "{":
            i += 1
            paths: list[list[str]] = []
            while True:
                i = _SPACE.match(text, i).end()
                if i >= len(text) or text[i] == "}":
                    return paths, i + 1
                inner, i = _use_tree(text, i)
                paths += [segments + [s for s in path if s != "self"] for path in inner]
                while i < len(text) and text[i] not in ",}":
                    i += 1  # `as alias`
                if i < len(text) and text[i] == ",":
                    i += 1
        if i < len(text) and text[i] == "*":
            return [segments], i + 1
        ident = _IDENT.match(text, i)
        if not ident:
            return [segments], i
        segments.append(ident.group())
        i = _SPACE.match(text, ident.end()).end()
        if not text.startswith("::", i):
            return [segments], i
        i += 2


_CRATE = re.compile(r"(?<![\w$])crate::")


def crate_paths(text: str) -> list[tuple[int, str]]:
    """`crate::` 之后的每条路径（展开 `{}` 分组），带行号。"""
    found = []
    for m in _CRATE.finditer(text):
        line = text.count("\n", 0, m.start()) + 1
        paths, _ = _use_tree(text, m.end())
        found += [(line, "::".join(p)) for p in paths if p]
    return found


_MOD = re.compile(r"((?:#\[[^\]]*\]\s*)*)(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;")
_PATH_MOUNT = re.compile(r'#\[path\s*=\s*"([^"]+)"\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*;')
_ALIAS = re.compile(r"^\s*use\s+(yeschoy_\w+)\s*(::\s*\{[^}]*\}|::\s*\w+|as\s+\w+)\s*;", re.M)


def aliases(lib_rs: str) -> dict[str, str]:
    """lib.rs 根上给 workspace crate 模块取的别名：别名 -> crate 包名。"""
    found: dict[str, str] = {}
    for crate, rest in _ALIAS.findall(blank(lib_rs)):
        package = crate.replace("_", "-")
        rest = rest.strip()
        if rest.startswith("as"):
            names = [rest[2:].strip()]
        else:
            names = [n.strip() for n in rest[2:].strip().strip("{}").split(",")]
        for name in names:
            if name:
                found[name.split(" as ")[-1].strip()] = package
    return found


def own_modules(lib_rs: str) -> set[str]:
    """lib.rs 声明的非测试本地 `mod`（不含 `use yeschoy_*` 别名）。"""
    found = set()
    for attrs, name in _MOD.findall(blank(lib_rs)):
        if not _CFG_TEST.search(attrs):
            found.add(name)
    return found


def collect_crate(src: Path) -> tuple[dict[str, list[tuple[str, int, str]]], set[str]]:
    """单个 crate 内部各本地模块的生产代码 `crate::` 引用。"""
    modules = own_modules((src / "lib.rs").read_text(encoding="utf-8"))
    files = {
        p.relative_to(src).as_posix(): p.read_text(encoding="utf-8")
        for p in sorted(src.rglob("*.rs"))
    }
    owner = {}
    for rel in files:
        head = rel.split("/", 1)[0]
        owner[rel] = head[:-3] if head.endswith(".rs") else head
    for rel, text in files.items():
        for target in _PATH_MOUNT.findall(text):
            mounted = (Path(rel).parent / target).as_posix()
            if mounted in owner:
                owner[mounted] = owner[rel]
    refs: dict[str, list[tuple[str, int, str]]] = {m: [] for m in modules}
    for rel, text in files.items():
        module = owner[rel]
        if module not in refs or rel.endswith("/tests.rs"):
            continue
        code = production(blank(text))
        for line, path in crate_paths(code):
            target = path.split("::", 1)[0]
            if target in modules and target != module:
                refs[module].append((rel, line, path))
    return refs, modules


def _cycles(edges: dict[str, set[str]]) -> list[tuple[str, ...]]:
    index, low, stack, on, found, counter = {}, {}, [], set(), [], [0]

    def visit(node: str) -> None:
        index[node] = low[node] = counter[0]
        counter[0] += 1
        stack.append(node)
        on.add(node)
        for nxt in sorted(edges.get(node, ())):
            if nxt not in index:
                visit(nxt)
                low[node] = min(low[node], low[nxt])
            elif nxt in on:
                low[node] = min(low[node], index[nxt])
        if low[node] == index[node]:
            component = []
            while True:
                top = stack.pop()
                on.discard(top)
                component.append(top)
                if top == node:
                    break
            if len(component) > 1:
                found.append(tuple(sorted(component)))

    sys.setrecursionlimit(max(1000, 10 * len(edges)))
    for node in sorted(edges):
        if node not in index:
            visit(node)
    return sorted(found, key=lambda c: (-len(c), c))


def crate_problems(metadata: dict, lib_rs: str) -> list[str]:
    """workspace 里 `crates/*` 的依赖图、应用壳模块名单与别名是否守规矩。"""
    found = []
    expected_layers = set(ALLOWED) - {FRAMEWORK_LAYER}
    actual_layers = set(CRATE_LAYERS.values())
    if actual_layers != expected_layers:
        found.append(
            f"CRATE_LAYERS layers {sorted(actual_layers)} != ALLOWED domain layers {sorted(expected_layers)}"
        )

    app_own = own_modules(lib_rs)
    unregistered_app = sorted(app_own - APP_MODULES)
    missing_app = sorted(APP_MODULES - app_own)
    if unregistered_app:
        found.append(
            f"App shell modules missing from APP_MODULES (move domain code into crates/*): {unregistered_app}"
        )
    if missing_app:
        found.append(f"APP_MODULES lists modules that no longer exist: {missing_app}")

    for module, package in sorted(aliases(lib_rs).items()):
        if package not in CRATE_LAYERS:
            found.append(f"{module} is aliased from {package}, which is not in CRATE_LAYERS")

    members = set(metadata.get("workspace_members", []))
    seen = set()
    for package in metadata.get("packages", []):
        if package.get("id") not in members:
            continue
        manifest = Path(package.get("manifest_path", "")).as_posix()
        if "/crates/" not in manifest:
            continue
        name = package["name"]
        seen.add(name)
        if name not in CRATE_LAYERS:
            found.append(f"Crate {name} is missing from CRATE_LAYERS")
            continue
        layer = CRATE_LAYERS[name]
        for dep in package.get("dependencies", []):
            if dep.get("kind") == "dev":
                continue
            target = dep["name"]
            if any(target == f or target.startswith(f + "-") for f in FORBIDDEN_IN_CRATES):
                found.append(f"Crate {name} must not depend on {target}")
            if target in CRATE_LAYERS:
                target_layer = CRATE_LAYERS[target]
                if target_layer != layer and target_layer not in ALLOWED[layer]:
                    found.append(
                        f"Crate {name} ({layer}) must not depend on {target} ({target_layer})"
                    )
    for name in sorted(set(CRATE_LAYERS) - seen):
        found.append(f"CRATE_LAYERS lists crates that no longer exist: {name}")
    return found


def proxy_problems(root: Path = ROOT) -> list[str]:
    """`yeschoy-bridges` 里只有名单上的桥接文件可以引用 vendored `crate::proxy`。"""
    bridges_src = root / "crates" / "yeschoy-bridges" / "src"
    if not bridges_src.is_dir():
        return [f"Missing bridges crate source directory: {bridges_src}"]
    found = []
    for path in sorted(bridges_src.rglob("*.rs")):
        rel = path.relative_to(bridges_src).as_posix()
        if rel in ("lib.rs",) or rel.startswith("proxy/") or rel in PROXY_ALLOWED_CALLERS:
            continue
        code = production(blank(path.read_text(encoding="utf-8")))
        bad = [
            line
            for line, crate_path in crate_paths(code)
            if crate_path == "proxy" or crate_path.startswith("proxy::")
        ]
        if bad:
            found.append(
                f"crates/yeschoy-bridges/src/{rel}:{bad[0]} references crate::proxy; "
                f"only {sorted(PROXY_ALLOWED_CALLERS)} may reach into vendored proxy/"
            )
    return found


def crate_cycle_problems(root: Path = ROOT, allowed=None) -> tuple[list[str], dict[str, list[list[str]]]]:
    """每个 `crates/*` 内部的模块环，和 CRATE_CYCLES 双向核对。"""
    allowed = CRATE_CYCLES if allowed is None else allowed
    found, seen = [], set()
    reported: dict[str, list[list[str]]] = {}
    for lib in sorted((root / "crates").glob("*/src/lib.rs")):
        package = lib.parent.parent.name
        seen.add(package)
        refs, own = collect_crate(lib.parent)
        edges = {
            m: {path.split("::", 1)[0] for _, _, path in refs.get(m, [])} & own for m in own
        }
        cycles_found = _cycles(edges)
        if cycles_found:
            reported[package] = [list(c) for c in cycles_found]
        actual = {frozenset(c) for c in cycles_found}
        expected = allowed.get(package, frozenset())
        for cycle in sorted(actual - expected, key=sorted):
            found.append(f"New module cycle inside {package}: {sorted(cycle)}")
        for cycle in sorted(expected - actual, key=sorted):
            found.append(
                f"Module cycle inside {package} no longer exists (remove it): {sorted(cycle)}"
            )
    for package in sorted(set(allowed) - seen):
        found.append(f"CRATE_CYCLES lists crates that no longer exist: {package}")
    return found, reported


def cargo_metadata() -> dict:
    result = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--offline"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=120,
        check=False,
    )
    if result.returncode != 0:
        raise BoundaryError(f"cargo metadata failed: {result.stderr.strip()[:400]}")
    return json.loads(result.stdout)


def main(argv: list[str]) -> int:
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is not None:
            reconfigure(encoding="utf-8", errors="replace")
    try:
        lib_rs = (SRC / "lib.rs").read_text(encoding="utf-8")
        errors = crate_problems(cargo_metadata(), lib_rs)
        errors += proxy_problems()
        cycle_errors, reported_cycles = crate_cycle_problems()
        errors += cycle_errors
    except (BoundaryError, OSError, subprocess.TimeoutExpired, json.JSONDecodeError) as error:
        print(f"Module boundary check failed: {error}", file=sys.stderr)
        return 1
    report = {
        "crates": len(CRATE_LAYERS),
        "app_modules": len(APP_MODULES),
        "exceptions": 0,
        "crate_cycles": reported_cycles,
        "violations": len(errors),
        "errors": errors,
    }
    if "--json" in argv:
        print(json.dumps(report, ensure_ascii=False, indent=2))
    else:
        cycle_count = sum(len(items) for items in reported_cycles.values())
        print(
            f"crates={report['crates']} app_modules={report['app_modules']} "
            f"violations={report['violations']} exceptions=0 crate_cycles={cycle_count}"
        )
    for error in errors:
        print(error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
