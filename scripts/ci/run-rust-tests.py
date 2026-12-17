"""Compile and verify the active native suite; never accept an empty green run."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys


# Windows 上 stdout 默认是 cp1252，而测试输出里有中文（`#[ignore]` 的理由就是
# 一句中文），转码失败会让整个步骤以 UnicodeEncodeError 收场 —— 测试全过了，
# 打印的时候挂掉。转码不是这个脚本要守的东西，写不出来就替换。
for stream in (sys.stdout, sys.stderr):
    reconfigure = getattr(stream, "reconfigure", None)
    if reconfigure is not None:
        reconfigure(encoding="utf-8", errors="replace")


ROOT = Path(__file__).resolve().parents[2]
LIBRARY = "yeschoy_desktop_lib"
# 应用壳的库是 staticlib/cdylib/rlib，其余 crate 是普通 lib。
LIBRARY_KINDS = frozenset({"lib", "rlib", "dylib", "cdylib", "staticlib"})

# 下面三份名单都按**测试函数名**点名，不写模块路径：把测试挪到别的模块（拆文件、
# 改目录）不该让 CI 变红。代价是名字必须在整套测试里唯一，否则就点不准是哪一个
# —— `resolve_named` 遇到重名直接失败，要么改测试名，要么别把它放进名单。
REQUIRED_TESTS = frozenset(
    {
        "diagnostics_contract_catalog_is_exact_and_fixed_to_tls_port",
        "diagnostics_contract_layer_catalog_is_fixed_and_ordered",
        "diagnostics_contract_request_id_rejects_network_or_path_input",
        "detected_version_is_exact_and_read_only",
        "fixed_catalog_and_empty_state",
        "multiple_installations_fail_closed",
        "probe_failure_and_timeout_are_isolated",
    }
)


# 允许被跳过的测试，**逐个点名**。
#
# 这条守卫的用意是「不许出现空的绿」，而不是「不许有 `#[ignore]`」—— 真机夹具
# 要本机装着 codex CLI、还要 15731 空闲，CI 里跑不了，但它留在仓库里是有价值的
# （见它自己的文档）。点名而不是放行任意数量，是为了让**新加的** `#[ignore]`
# 照样把 CI 弄红：那种才是「悄悄不跑了」。
ALLOWED_IGNORED = frozenset(
    {
        # codex_responses_bridge：要本机装着 codex CLI、15731 空闲。
        "real_codex_cli_drives_the_bridge_end_to_end",
        # 真的连官方下载源把命令行应用装一遍再运行：要联网、要下几百兆，CI 里不跑。
        "real_official_cli_packages_install_and_run",
    }
)
# 平台专属的真机 e2e（需要真装好的 DeepSeek Harness，由 dsh-*-discovery.yml 跑）。
# 只在对应平台编译进来，所以按平台点名。
PLATFORM_IGNORED = {
    "win32": {
        "e2e_windows_dsh_desktop_is_discovered",
        "e2e_windows_workbuddy_is_discovered",
    },
    "darwin": {
        "e2e_macos_dsh_desktop_is_discovered",
        "e2e_macos_workbuddy_is_discovered",
    },
}
EXPECTED_IGNORED = frozenset(ALLOWED_IGNORED | PLATFORM_IGNORED.get(sys.platform, set()))


# 跑测试时环回地址不走代理。
#
# 原样拷贝的 `proxy/error.rs` 自带一条测试，用 `reqwest::Client::new()` 连本机一个
# 刚释放的端口，期望连接被拒。开发机开着系统代理时请求被代理接走、回来的是 502，
# 这条就红 —— CI 没有代理，只有本地会撞上。那个文件不能改（sha256 守着），所以
# 在这里把环回地址加进 `NO_PROXY`。
LOOPBACK_HOSTS = ("127.0.0.1", "localhost", "::1")


class VerificationError(RuntimeError):
    pass


def environment_for_tests(base) -> dict[str, str]:
    """测试进程的环境：原样继承，只往 `NO_PROXY` 里追加环回地址。"""
    env = dict(base)
    # reqwest 先看大写的、再看小写的；只写大写的一个，Windows 上环境变量名不分大小写。
    current = env.get("NO_PROXY") or env.get("no_proxy") or ""
    hosts = [host.strip() for host in current.split(",") if host.strip()]
    # `*` 已经是「全都不走代理」，再往后拼别的反而会让它不再被当成通配。
    if "*" not in hosts:
        hosts += [host for host in LOOPBACK_HOSTS if host not in hosts]
        env["NO_PROXY"] = ",".join(hosts)
    return env


def run_command(argv: list[str], root: Path, timeout: int, *, cargo=False, env=None):
    # No shell, secret, home-directory or TEMP/TMP override. In particular,
    # Windows link.exe/mt.exe must keep using the native runner temp directory.
    result = subprocess.run(
        argv,
        cwd=root,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        check=False,
        env=env,
    )
    if cargo:
        for line in result.stdout.splitlines():
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                continue
            if isinstance(event, dict) and event.get("reason") == "compiler-message":
                print(event.get("message", {}).get("rendered", ""), end="")
    else:
        print(result.stdout, end="")
    print(result.stderr, end="", file=sys.stderr)
    if result.returncode != 0:
        raise VerificationError(f"{argv[0]} exited with {result.returncode}")
    return result.stdout


def select_test_binaries(output: str) -> dict[str, str]:
    """workspace 里每个库的单元测试二进制：库名 -> 可执行文件。应用壳那个必须在。"""
    binaries: dict[str, list[str]] = {}
    for line in output.splitlines():
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (
            isinstance(event, dict)
            and event.get("reason") == "compiler-artifact"
            and LIBRARY_KINDS.intersection(event.get("target", {}).get("kind", []))
            and event.get("profile", {}).get("test") is True
            and isinstance(event.get("executable"), str)
            and event["executable"]
        ):
            binaries.setdefault(event["target"]["name"], []).append(event["executable"])
    if LIBRARY not in binaries:
        raise VerificationError(f"Expected a {LIBRARY} test binary; found {sorted(binaries)}")
    repeated = sorted(name for name, found in binaries.items() if len(found) != 1)
    if repeated:
        raise VerificationError(f"Expected one test binary per library; repeated: {repeated}")
    return {name: found[0] for name, found in binaries.items()}


def test_name(path: str) -> str:
    """`a::tests::b` → `b`：名单只认函数名。"""
    return path.rsplit("::", 1)[-1]


def resolve_named(paths: set[str], wanted: frozenset[str], label: str) -> dict[str, str]:
    """把名单里的每个名字对到唯一的完整路径；缺了或重名都失败。"""
    found: dict[str, list[str]] = {name: [] for name in wanted}
    for path in paths:
        name = test_name(path)
        if name in found:
            found[name].append(path)
    missing = sorted(name for name, hits in found.items() if not hits)
    if missing:
        raise VerificationError(f"{label} are missing: {missing}")
    ambiguous = {name: sorted(hits) for name, hits in found.items() if len(hits) > 1}
    if ambiguous:
        raise VerificationError(
            f"{label} must have unique test names to be named here: {ambiguous}"
        )
    return {name: hits[0] for name, hits in found.items()}


def listed_tests(output: str, required: frozenset[str] = REQUIRED_TESTS) -> set[str]:
    names = re.findall(r"^([^\s]+): test$", output, flags=re.MULTILINE)
    if not names or len(names) != len(set(names)):
        raise VerificationError("Native test discovery is empty or duplicated")
    resolve_named(set(names), required, "Current candidate tests")
    return set(names)


def verify_ignored(
    names: set[str], ignored: set[str], expected: frozenset[str] = EXPECTED_IGNORED
) -> None:
    resolve_named(names, expected, "Declared ignored tests")
    if {test_name(path) for path in ignored} != expected or len(ignored) != len(expected):
        raise VerificationError(
            f"Ignored tests changed; expected {sorted(expected)}, "
            f"found {sorted(ignored)}"
        )


def verify_test_summary(output: str, expected_count: int, ignored_count: int) -> None:
    summaries = re.findall(
        r"^test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored; "
        r"(\d+) measured; (\d+) filtered out;",
        output,
        flags=re.MULTILINE,
    )
    if len(summaries) != 1 or tuple(map(int, summaries[0])) != (
        expected_count,
        0,
        ignored_count,
        0,
        0,
    ):
        raise VerificationError("Native tests did not all pass without skips or filters")


def verify(root: Path = ROOT) -> int:
    # 分层边界检查不用编译、不到一秒，放在最前面：违规时不必先等一轮编译。
    run_command(
        [sys.executable, "scripts/ci/check_module_boundaries.py"], root, timeout=120
    )
    artifacts = run_command(
        [
            "cargo",
            "test",
            "--locked",
            "--workspace",
            "--lib",
            "--no-run",
            "--message-format=json",
        ],
        root,
        timeout=2400,
        cargo=True,
    )
    binaries = select_test_binaries(artifacts)
    # 每个二进制里的测试路径前面加上库名，跨 crate 不会撞名；名单仍按函数名点名。
    listing, ignored_listing = [], []
    for library, binary in sorted(binaries.items()):
        for path in re.findall(
            r"^([^\s]+): test$",
            run_command([binary, "--list", "--format=terse"], root, timeout=120),
            flags=re.MULTILINE,
        ):
            listing.append(f"{library}::{path}: test\n")
        for path in re.findall(
            r"^([^\s]+): test$",
            run_command([binary, "--ignored", "--list", "--format=terse"], root, timeout=120),
            flags=re.MULTILINE,
        ):
            ignored_listing.append(f"{library}::{path}")
    names = listed_tests("".join(listing))
    ignored = set(ignored_listing)
    verify_ignored(names, ignored)
    for library, binary in sorted(binaries.items()):
        own = sum(1 for name in names if name.startswith(f"{library}::"))
        own_ignored = sum(1 for name in ignored if name.startswith(f"{library}::"))
        output = run_command(
            [binary, "--test-threads=1", "--color=never"],
            root,
            timeout=300,
            env=environment_for_tests(os.environ),
        )
        verify_test_summary(output, own - own_ignored, own_ignored)
    print(
        f"Verified {len(names) - len(ignored)} current native tests in {len(binaries)} "
        f"libraries: no failures or filters, and only the {len(ignored)} declared ignored."
    )
    return len(names)


def main() -> int:
    try:
        verify()
    except (VerificationError, OSError, subprocess.TimeoutExpired) as error:
        print(f"Native CI verification failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
