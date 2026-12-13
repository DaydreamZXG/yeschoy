"""发布门禁：要发布的这个提交上，原生测试（clippy + Rust 测试）必须已经在 CI 里跑绿。

release.yml 的 gate 在 ubuntu 上跑，不编译原生代码：Linux 不在 CI 矩阵里，在 gate 里装
Tauri 的系统依赖再整个编一遍，既慢，又会第一次在 Linux 上跑原生测试（见
docs/architecture/10-open-questions.md 的 Q6、Q9）。clippy 和原生测试已经在 ci.yml 的
`Native tests (...)` 里对每次合入 main 的提交跑过，这里只核对那一次的结果，不重跑。

用法（gate 里先用 gh 取这个提交的检查结果）：
  gh api "repos/$GITHUB_REPOSITORY/commits/$GITHUB_SHA/check-runs?per_page=100" > check-runs.json
  python3 scripts/ci/require_green_ci.py check-runs.json
"""

import json
from pathlib import Path
import sys

# 名字 = ci.yml 里 native 任务的 `name: Native tests (${{ matrix.platform }})` 加上默认矩阵的两个
# platform。test_require_green_ci.py 会拿 ci.yml 核对，改名而这里没改会在 gate 的 Python 单测里失败。
REQUIRED = (
    "Native tests (Windows x64)",
    "Native tests (macOS Apple Silicon)",
)
NATIVE_PREFIX = "Native tests ("
# 手动打开的 macOS Intel 之类：跑了就不能是红的，没跑不拦。
PASSING = {"success", "neutral", "skipped"}


def problems(payload: object) -> list[str]:
    if not isinstance(payload, dict) or not isinstance(payload.get("check_runs"), list):
        return ["检查结果的格式不对：没有 check_runs 列表"]
    runs = payload["check_runs"]
    total = payload.get("total_count")
    if isinstance(total, int) and total > len(runs):
        return [f"这个提交有 {total} 个检查，一次只取到 {len(runs)} 个；脚本没做分页，需要先补上"]
    latest: dict[str, dict] = {}
    for run in runs:
        if not isinstance(run, dict) or not isinstance(run.get("name"), str):
            continue
        # 同名重跑时 API 默认只给最新的；万一不是，取 id 最大的那次。
        previous = latest.get(run["name"])
        if previous is None or run.get("id", 0) > previous.get("id", 0):
            latest[run["name"]] = run
    found = []
    for name in REQUIRED:
        run = latest.get(name)
        if run is None:
            found.append(f"没有找到「{name}」：CI 没在这个提交上跑过，或者检查改了名")
        elif run.get("status") != "completed":
            found.append(f"「{name}」还没跑完（{run.get('status')}），等它绿了再发")
        elif run.get("conclusion") != "success":
            found.append(f"「{name}」的结论是 {run.get('conclusion')}，不是 success")
    for name, run in sorted(latest.items()):
        if (
            name.startswith(NATIVE_PREFIX)
            and name not in REQUIRED
            and run.get("status") == "completed"
            and run.get("conclusion") not in PASSING
        ):
            found.append(f"「{name}」的结论是 {run.get('conclusion')}")
    return found


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("用法: require_green_ci.py <check-runs.json>", file=sys.stderr)
        return 2
    found = problems(json.loads(Path(argv[1]).read_text(encoding="utf-8")))
    for line in found:
        print(f"::error::{line}")
    if not found:
        print("原生测试在这个提交上已全绿：" + "、".join(REQUIRED))
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
