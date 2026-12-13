"""Rust 模块分层边界检查：生产代码里的 `crate::` 引用只许往下层走。

正在从单 crate 搬到 workspace 多 crate（docs/architecture/12-open-source-restructure.md）。
搬迁期间两种口径并存：

- 还在应用壳 crate 里的模块，照旧做下面的词法扫描。已经搬进 `crates/` 的模块，
  在 lib.rs 里用 `use yeschoy_xxx::名字;` 取了同名别名，扫描把别名当成那一层的
  模块，引用它的边照样核对。
- 搬出去的 crate 之间的依赖由 Cargo 强制：`crate_problems` 读 `cargo metadata`，
  要求每个 `crates/*` 只依赖 ALLOWED 放行的层对应的 crate，并且不依赖 tauri。

分层见 docs/architecture/06-target-architecture.md 6.2。文件原地不动，分层先落在
这张表里（搬目录会打断 git blame 和在途分支）；表和检查在同一个文件里，改分层就
得改这个脚本，文档改了脚本没改的情况不会发生。

规则：
- 每个顶层模块（`src/<name>.rs` 或 `src/<name>/`）都要在 LAYERS 里登记；新模块
  不登记、登记的模块已不存在，都失败。
- 同层随便引用；跨层只能引用 ALLOWED 里列出的层。EXCEPTIONS 把一条跨层边限定到
  具体路径前缀（例如转发只许碰 `upstream_auth`）。
- KNOWN_VIOLATIONS 是迁移期的棘轮：现存违规逐条点名。新增的失败；已经修掉却还
  留在名单里的也失败，名单只会变短。
- 层内的模块环只许是 INTRA_LAYER_CYCLES 点名的那几个，同样双向核对。
- ALLOWED 本身必须无环，所以违规清零之后层与层之间就不可能成环。

只看生产代码：`#[cfg(test)]` 标注的条目、`tests.rs`、只在测试里编译的顶层模块都
不算；注释和字符串里的 `crate::` 不算。口径基于词法，不做名字解析：
`use crate::a; a::b()` 记作对 `a` 的引用。

用法：python3 scripts/ci/check_module_boundaries.py [--json]
"""

import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
SRC = ROOT / "apps" / "desktop" / "src-tauri" / "src"

# 由下往上。每层能依赖哪些层写在 ALLOWED 里，不靠这个顺序推断；顺序只用来排版。
LAYERS = {
    # 工具注册表：纯数据，不引用任何模块，谁都能用。
    "registry": {"tool_registry"},
    # 平台原语：HOME、数据目录、钥匙串、日志、界面语言、窗口外观、退出闸门。
    "platform": {
        # 领域层发给界面的事件（EventSink）：领域代码靠它发进度，不认识 Tauri。
        "events",
        "legacy",
        "logging",
        # 站点地址的硬规则（原 station_origin）：凭据层和站点层都要用，放在最底下。
        "origin_rules",
        "platform",
        "shutdown_coordinator",
        "storage",
        "ui_language",
    },
    "net": {"net_route"},
    "catalog": {"model_catalog", "provider_presets", "tool_model_profile"},
    "station": {
        "account_finance",
        "account_v2",
        "connectivity",
        "connectivity_core",
        "oauth_pkce",
        "probe_marks",
        "request_diagnostics",
        "station_connect",
        "station_connect_exchange",
        "station_connect_loopback",
        "station_probe",
        "station_trust",
        # 设备凭据对外的口子，背后是 account_v2::app_token；应用壳拿它实现 UpstreamAuth。
        "upstream_auth",
    },
    # 钥匙串里的应用凭据。转发要读它，所以单独一层、在转发之下。
    "credentials": {"tool_credentials"},
    # 原样拷贝的 CC Switch 代码（proxy、它的数据结构 provider）是 yeschoy-bridges 的私有
    # 模块：别的 crate 引用不到，crate 里只有两座桥能碰（proxy::tests 守着）。
    "bridges": {
        "claude_bridge",
        "cline_bridge",
        "codex_responses_bridge",
        "hermes_bridge",
        "local_bridge",
        "openclaw_bridge",
        "opencode_bridge",
        "provider",
        "proxy",
        "token_estimate",
    },
    # 适配器在转发之上：适配器负责起停自己的转发、把转发地址写进应用配置。
    "tools": {
        "common",
        "desktop_app_discovery",
        "desktop_app_discovery_core",
        "manual_locations",
        "manual_store",
        "shell_environment",
        "tool_adapters",
        "tool_discovery",
        "tool_discovery_core",
        "tool_selection_core",
        "windows_cli_locations",
    },
    "recovery": {"connection_recovery"},
    "install": {"app_installation"},
    "activation": {
        "claude_login_takeover",
        "codex_history_takeover",
        "exit_restore",
        "open_connection",
        "tool_activation",
    },
    # 应用壳：lib.rs/main.rs 不在表里，它们本来就依赖一切。只有这一层可以用 Tauri：
    # commands/ 是注册给界面的全部命令，deep_link 和 tauri_events 把深链接、事件接到
    # 领域层，其余是窗口、菜单托盘、更新器这些本来就属于框架的东西。
    "app": {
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
    },
}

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
    "app": set(LAYERS) - {"app"},
}

# 跨层边只放行到这些路径前缀（层不在 ALLOWED 里也可以靠这里放行一部分）。
# 现在是空的：转发贴设备凭据改成了注入的 UpstreamAuth（local_bridge::upstream），
# 由应用壳的 station_upstream 接到站点层。
EXCEPTIONS: dict[tuple[str, str], tuple[str, ...]] = {}

# 已经搬进 `crates/` 的 crate 属于哪一层。crate 之间的依赖照 ALLOWED 核对。
CRATE_LAYERS = {
    "yeschoy-registry": "registry",
    "yeschoy-platform": "platform",
    "yeschoy-net": "net",
    "yeschoy-catalog": "catalog",
    "yeschoy-station": "station",
    "yeschoy-credentials": "credentials",
    "yeschoy-bridges": "bridges",
    "yeschoy-tools": "tools",
}
# 领域 crate 一律不许依赖的框架。
FORBIDDEN_IN_CRATES = ("tauri",)
# 应用壳 crate 里只有这一层的模块可以写 `tauri::`、`tauri_plugin_*::`。
FRAMEWORK_LAYER = "app"
_FRAMEWORK = re.compile(r"(?<![\w$])tauri(?:_plugin_\w+)?\s*::")

# 迁移期现存的违规，格式 "<模块> -> <被引用模块>"。只许删，不许加；P2 之后已经清零。
KNOWN_VIOLATIONS: frozenset[str] = frozenset()

# 允许存在的层内模块环（每项是环里全部模块）。tools 层原来的 5 模块环在 R6 拆掉了，
# 站点层的 4 模块环随 crate 记在 CRATE_CYCLES 里。
INTRA_LAYER_CYCLES: frozenset[frozenset[str]] = frozenset()

# 搬进 `crates/` 之后，crate 内部的模块环照样要点名：crate -> 允许的环。
# 同样双向核对，环拆掉了要从这里删。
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
    """lib.rs 根上给搬进 workspace crate 的模块取的别名：别名 -> crate 包名。

    认三种写法：`use yeschoy_x as name;`、`use yeschoy_x::name;`、
    `use yeschoy_x::{a, b};`。
    """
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


def top_modules(lib_rs: str) -> tuple[set[str], set[str]]:
    """lib.rs 声明的顶层模块（含搬出去的模块的别名），以及其中只在测试里编译的。"""
    modules, test_only = set(aliases(lib_rs)), set()
    for attrs, name in _MOD.findall(blank(lib_rs)):
        modules.add(name)
        if _CFG_TEST.search(attrs):
            test_only.add(name)
    return modules, test_only


def framework_lines(text: str) -> list[int]:
    """生产代码里写到 Tauri 的行号（已经过 blank 和 production）。"""
    return sorted({text.count("\n", 0, m.start()) + 1 for m in _FRAMEWORK.finditer(text)})


def crate_modules(root: Path = ROOT) -> dict[str, str]:
    """`crates/*` 的 lib.rs 里声明的模块（含私有的）：模块 -> crate 包名。

    应用壳不一定给每个模块都取别名（用不到就不取），所以模块登记以 crate 自己的
    清单为准。"""
    found: dict[str, str] = {}
    for lib in sorted((root / "crates").glob("*/src/lib.rs")):
        package = lib.parent.parent.name
        for name in re.findall(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;",
            blank(lib.read_text(encoding="utf-8")),
            re.M,
        ):
            found[name] = package
    return found


def collect(
    src: Path,
    extra_modules: "set[str] | frozenset[str]" = frozenset(),
) -> tuple[dict[str, list[tuple[str, int, str]]], set[str], dict[str, list[str]]]:
    """每个顶层模块的生产代码引用：模块 -> [(文件, 行, 路径)]；以及每个模块写到
    Tauri 的位置：模块 -> ["文件:行"]。`extra_modules` 是已经搬进 crate 的模块。"""
    modules, test_only = top_modules((src / "lib.rs").read_text(encoding="utf-8"))
    modules |= set(extra_modules)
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
    refs: dict[str, list[tuple[str, int, str]]] = {m: [] for m in modules - test_only}
    framework: dict[str, list[str]] = {}
    for rel, text in files.items():
        module = owner[rel]
        if module not in refs or rel.endswith("/tests.rs"):
            continue
        code = production(blank(text))
        for line, path in crate_paths(code):
            target = path.split("::", 1)[0]
            if target in modules and target != module:
                refs[module].append((rel, line, path))
        for line in framework_lines(code):
            framework.setdefault(module, []).append(f"{rel}:{line}")
    return refs, modules - test_only, framework


def layer_of() -> dict[str, str]:
    owners: dict[str, str] = {}
    for layer, members in LAYERS.items():
        for module in members:
            if module in owners:
                raise BoundaryError(f"{module} is listed in two layers")
            owners[module] = layer
    return owners


def permitted(source_layer: str, target_layer: str, path: str) -> bool:
    if source_layer == target_layer or target_layer in ALLOWED[source_layer]:
        return True
    prefixes = EXCEPTIONS.get((source_layer, target_layer), ())
    return any(path == p or path.startswith(p + "::") for p in prefixes)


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


def analyse(
    refs: dict[str, list[tuple[str, int, str]]],
    modules: set[str],
    framework: "dict[str, list[str]] | None" = None,
) -> dict:
    owners = layer_of()
    unmapped = sorted(modules - set(owners))
    missing = sorted(set(owners) - modules)
    violations: dict[str, list[str]] = {}
    module_edges: dict[str, set[str]] = {m: set() for m in modules}
    layer_edges: dict[str, set[str]] = {layer: set() for layer in LAYERS}
    for module, items in refs.items():
        if module not in owners:
            continue
        for rel, line, path in items:
            target = path.split("::", 1)[0]
            if target not in owners:
                continue
            module_edges[module].add(target)
            source_layer, target_layer = owners[module], owners[target]
            if source_layer != target_layer:
                layer_edges[source_layer].add(target_layer)
            if not permitted(source_layer, target_layer, path):
                violations.setdefault(f"{module} -> {target}", []).append(f"{rel}:{line} crate::{path}")
    intra = {
        m: {t for t in targets if owners.get(t) == owners.get(m)}
        for m, targets in module_edges.items()
    }
    return {
        "modules": len(modules),
        "unmapped": unmapped,
        "missing": missing,
        "violations": violations,
        "layer_cycles": _cycles(layer_edges),
        "module_cycles": _cycles(module_edges),
        "intra_layer_cycles": _cycles(intra),
        # 写到 Tauri 的非应用壳模块：领域层要的框架能力一律经 trait 注入（12.4）。
        "framework_outside_app": {
            module: places
            for module, places in sorted((framework or {}).items())
            if owners.get(module, FRAMEWORK_LAYER) != FRAMEWORK_LAYER
        },
    }


def problems(report: dict, known=None, cycles=None) -> list[str]:
    known = KNOWN_VIOLATIONS if known is None else known
    cycles = INTRA_LAYER_CYCLES if cycles is None else cycles
    found = []
    if report["unmapped"]:
        found.append(f"Modules missing from LAYERS: {report['unmapped']}")
    if report["missing"]:
        found.append(f"LAYERS lists modules that no longer exist: {report['missing']}")
    for module, places in report.get("framework_outside_app", {}).items():
        found.append(
            f"{module} uses Tauri ({', '.join(places[:3])}); only the {FRAMEWORK_LAYER} layer may, "
            "inject what the domain needs through a trait instead"
        )
    new = sorted(set(report["violations"]) - known)
    for key in new:
        found.append(f"New boundary violation {key}: " + "; ".join(report["violations"][key][:3]))
    stale = sorted(known - set(report["violations"]))
    if stale:
        found.append(f"Fixed violations still listed in KNOWN_VIOLATIONS (remove them): {stale}")
    actual = {frozenset(c) for c in report["intra_layer_cycles"]}
    for cycle in sorted(actual - cycles, key=sorted):
        found.append(f"New intra-layer cycle: {sorted(cycle)}")
    for cycle in sorted(cycles - actual, key=sorted):
        found.append(f"Intra-layer cycle no longer exists (remove it): {sorted(cycle)}")
    return found


def crate_problems(metadata: dict, lib_rs: str) -> list[str]:
    """workspace 里 `crates/*` 的依赖和别名是否守规矩（`metadata` 是 `cargo metadata` 的输出）。"""
    found = []
    owners = layer_of()
    for module, package in sorted(aliases(lib_rs).items()):
        if package not in CRATE_LAYERS:
            found.append(f"{module} is aliased from {package}, which is not in CRATE_LAYERS")
        elif owners.get(module) != CRATE_LAYERS[package]:
            found.append(
                f"{module} is aliased from {package} ({CRATE_LAYERS[package]}) "
                f"but LAYERS puts it in {owners.get(module)}"
            )
    for module, package in sorted(crate_modules().items()):
        if package in CRATE_LAYERS and owners.get(module) != CRATE_LAYERS[package]:
            found.append(
                f"{module} lives in {package} ({CRATE_LAYERS[package]}) "
                f"but LAYERS puts it in {owners.get(module)}"
            )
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


def crate_cycle_problems(root: Path = ROOT, allowed=None) -> list[str]:
    """每个 `crates/*` 内部的模块环，和 CRATE_CYCLES 双向核对。"""
    allowed = CRATE_CYCLES if allowed is None else allowed
    found, seen = [], set()
    for lib in sorted((root / "crates").glob("*/src/lib.rs")):
        package = lib.parent.parent.name
        seen.add(package)
        src = lib.parent
        refs, modules, _ = collect(src)
        own = modules - set(aliases(lib.read_text(encoding="utf-8")))
        edges = {
            m: {path.split("::", 1)[0] for _, _, path in refs.get(m, [])} & own for m in own
        }
        actual = {frozenset(c) for c in _cycles(edges)}
        expected = allowed.get(package, frozenset())
        for cycle in sorted(actual - expected, key=sorted):
            found.append(f"New module cycle inside {package}: {sorted(cycle)}")
        for cycle in sorted(expected - actual, key=sorted):
            found.append(f"Module cycle inside {package} no longer exists (remove it): {sorted(cycle)}")
    for package in sorted(set(allowed) - seen):
        found.append(f"CRATE_CYCLES lists crates that no longer exist: {package}")
    return found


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
        report = analyse(*collect(SRC, set(crate_modules())))
        errors = problems(report)
        errors += crate_problems(cargo_metadata(), (SRC / "lib.rs").read_text(encoding="utf-8"))
        errors += crate_cycle_problems()
    except (BoundaryError, OSError, subprocess.TimeoutExpired, json.JSONDecodeError) as error:
        print(f"Module boundary check failed: {error}", file=sys.stderr)
        return 1
    if "--json" in argv:
        print(json.dumps(report, ensure_ascii=False, indent=2))
    else:
        print(
            f"modules={report['modules']} violations={len(report['violations'])} "
            f"layer_cycles={len(report['layer_cycles'])} "
            f"largest_module_cycle={len(report['module_cycles'][0]) if report['module_cycles'] else 0} "
            f"intra_layer_cycles={len(report['intra_layer_cycles'])}"
        )
    for error in errors:
        print(error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
