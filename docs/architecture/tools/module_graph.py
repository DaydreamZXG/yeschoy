#!/usr/bin/env python3
"""YesChoy Rust 模块依赖度量（架构验收用，只读）。

统计 src-tauri/src 下顶层模块之间的生产代码依赖：
- 顶层模块 = src/<name>.rs 或 src/<name>/；被 #[path = "x.rs"] 挂到别的模块下的文件归入挂载它的顶层模块。
- 依赖边 = 生产代码里出现 `crate::<module>`（含 `crate::{a, b}`）。
- 生产代码 = 文件中第一个 `#[cfg(test)] mod tests` 之前的部分；`*/tests.rs` 不计。
- lib.rs / main.rs 是组合根，不计入。
- layer_sizes = 按 scripts/ci/check_module_boundaries.py 的 LAYERS 汇总每层的模块数、总行数、生产行数。
- tool_literals = 生产代码里工具 slug 字符串字面量（如 "zcode"）的个数，slug 取自
  contracts/tool-registry.golden.json；proxy/ 不计，lib.rs 计入（它也会按工具分支）。
  文件里零散的 #[cfg(test)] 函数切不掉，会算进去。

用法：python3 docs/architecture/tools/module_graph.py [--json] [--src <src-tauri/src 的另一份拷贝>]
口径是近似的（基于文本匹配），只用于看趋势和做验收对比，不用于证明某条依赖不存在。
"""
import json
import os
from pathlib import Path
import re
import runpy
import sys

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "src-tauri", "src")
ROOT = os.path.normpath(ROOT)
if "--src" in sys.argv:
    ROOT = os.path.abspath(sys.argv[sys.argv.index("--src") + 1])
GOLDEN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "contracts", "tool-registry.golden.json")
CHECKER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "scripts", "ci", "check_module_boundaries.py")
TEST_MOD = re.compile(r"^#\[cfg\(test\)\]\s*\n\s*(pub(\(crate\))?\s+)?mod tests\s*\{", re.M)
PATH_MOUNT = re.compile(r'#\[path\s*=\s*"([^"]+)"\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*;')


def top_of(rel):
    parts = rel.split(os.sep)
    return parts[0][:-3] if len(parts) == 1 else parts[0]


def tool_literals(files):
    with open(GOLDEN, encoding="utf-8") as handle:
        slugs = [tool["id"] for tool in json.load(handle)["tools"]]
    literal = re.compile('"(?:%s)"' % "|".join(map(re.escape, slugs)))
    per_file = {}
    for rel, src in files.items():
        if rel.startswith("proxy" + os.sep) or rel.endswith("tests.rs"):
            continue
        m = TEST_MOD.search(src)
        count = len(literal.findall(src[: m.start()] if m else src))
        if count:
            per_file[rel] = count
    return sum(per_file.values()), sorted(per_file.items(), key=lambda x: -x[1])


def main():
    files = {}
    for dp, _, fns in os.walk(ROOT):
        for f in fns:
            if f.endswith(".rs"):
                p = os.path.join(dp, f)
                files[os.path.relpath(p, ROOT)] = open(p, encoding="utf-8").read()
    owner = {rel: top_of(rel) for rel in files}
    # #[path] 挂载：被挂文件归入挂载者的顶层模块
    for rel, src in files.items():
        for target in PATH_MOUNT.findall(src):
            t = os.path.normpath(os.path.join(os.path.dirname(rel), target))
            if t in owner:
                owner[t] = owner[rel]
    mods, sizes = {}, {}
    for rel, src in files.items():
        top = owner[rel]
        if top in ("lib", "main") or rel.endswith("tests.rs"):
            continue
        m = TEST_MOD.search(src)
        prod = src[: m.start()] if m else src
        sizes[rel] = (src.count("\n"), prod.count("\n"))
        mods.setdefault(top, []).append(prod)
    boundaries = runpy.run_path(CHECKER)
    refs, names = boundaries["collect"](Path(ROOT))
    edges = {m: {path.split("::", 1)[0] for _, _, path in refs[m]} for m in names}
    layering = boundaries["analyse"](refs, names)
    sys.setrecursionlimit(10000)
    index, low, stack, on, sccs, counter = {}, {}, [], set(), [], [0]

    def strong(v):
        index[v] = low[v] = counter[0]
        counter[0] += 1
        stack.append(v)
        on.add(v)
        for w in sorted(edges[v]):
            if w not in index:
                strong(w)
                low[v] = min(low[v], low[w])
            elif w in on:
                low[v] = min(low[v], index[w])
        if low[v] == index[v]:
            comp = []
            while True:
                w = stack.pop()
                on.discard(w)
                comp.append(w)
                if w == v:
                    break
            sccs.append(sorted(comp))

    for v in sorted(names):
        if v not in index:
            strong(v)
    cycles = sorted((c for c in sccs if len(c) > 1), key=len, reverse=True)
    fan_in = {m: 0 for m in names}
    for m in names:
        for w in edges[m]:
            fan_in[w] += 1
    total = sum(t for t, _ in sizes.values())
    prod = sum(p for _, p in sizes.values())
    vendored = sum(t for rel, (t, _) in sizes.items() if rel.startswith("proxy" + os.sep))
    literals, literal_files = tool_literals(files)
    layer_of = {m: layer for layer, members in boundaries["LAYERS"].items() for m in members}
    layer_sizes = {layer: {"modules": set(), "lines": 0, "production": 0} for layer in boundaries["LAYERS"]}
    for rel, (t, p) in sizes.items():
        row = layer_sizes.get(layer_of.get(owner[rel]))
        if row is not None:
            row["modules"].add(owner[rel])
            row["lines"] += t
            row["production"] += p
    layer_sizes = {
        layer: {"modules": len(row["modules"]), "lines": row["lines"], "production": row["production"]}
        for layer, row in layer_sizes.items()
    }
    report = {
        "modules": len(names),
        "edges": sum(len(e) for e in edges.values()),
        "largest_cycle": len(cycles[0]) if cycles else 0,
        "cycles": cycles,
        "layer_cycles": layering["layer_cycles"],
        "layer_violations": len(layering["violations"]),
        "intra_layer_cycles": layering["intra_layer_cycles"],
        "fan_in_top": sorted(fan_in.items(), key=lambda x: -x[1])[:12],
        "fan_out_top": sorted(((m, len(e)) for m, e in edges.items()), key=lambda x: -x[1])[:12],
        "lines_total": total,
        "lines_production": prod,
        "lines_vendored_proxy": vendored,
        "layer_sizes": layer_sizes,
        "largest_files": sorted(((r, t, p) for r, (t, p) in sizes.items()), key=lambda x: -x[1])[:15],
        "tool_literals": literals,
        "tool_literals_by_file": literal_files[:15],
    }
    if "--json" in sys.argv:
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return
    print(f"modules={report['modules']} edges={report['edges']} largest_cycle={report['largest_cycle']}")
    for c in cycles:
        print(f"cycle({len(c)}): {' '.join(c)}")
    print(
        f"layers: violations={report['layer_violations']} layer_cycles={len(report['layer_cycles'])} "
        f"intra_layer_cycles={len(report['intra_layer_cycles'])}"
    )
    for c in report["layer_cycles"]:
        print(f"layer_cycle({len(c)}): {' '.join(c)}")
    print("fan_in:", report["fan_in_top"])
    print("fan_out:", report["fan_out_top"])
    print(f"lines total={total} production={prod} vendored_proxy={vendored}")
    for layer, row in report["layer_sizes"].items():
        print(f"layer {layer:<11} modules={row['modules']:2d} lines={row['lines']:6d} production={row['production']:6d}")
    for rel, t, p in report["largest_files"]:
        print(f"{t:6d} {p:6d} {rel}")
    print(f"tool_literals={literals}")
    for rel, n in report["tool_literals_by_file"]:
        print(f"{n:6d} {rel}")


if __name__ == "__main__":
    main()
