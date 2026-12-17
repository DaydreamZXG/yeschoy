import json
from pathlib import Path
import runpy
import unittest


script = runpy.run_path(str(Path(__file__).with_name("run-rust-tests.py")))
listed_tests = script["listed_tests"]
verify_ignored = script["verify_ignored"]
verify_test_summary = script["verify_test_summary"]
environment_for_tests = script["environment_for_tests"]
VerificationError = script["VerificationError"]
REQUIRED = frozenset({"keeps_the_contract", "rejects_bad_input"})
IGNORED = frozenset({"real_cli_end_to_end"})


def listing(*paths: str) -> str:
    return "".join(f"{path}: test\n" for path in paths) + "\n3 tests, 0 benchmarks\n"


class NamedTestsTest(unittest.TestCase):
    def test_named_tests_survive_a_module_move(self):
        before = listing("core::tests::keeps_the_contract", "core::tests::rejects_bad_input")
        after = listing(
            "diagnostics::core::contract::keeps_the_contract",
            "diagnostics::core::input::rejects_bad_input",
        )
        self.assertEqual(len(listed_tests(before, REQUIRED)), 2)
        self.assertEqual(len(listed_tests(after, REQUIRED)), 2)

    def test_a_missing_required_test_fails(self):
        with self.assertRaisesRegex(VerificationError, "missing.*rejects_bad_input"):
            listed_tests(listing("core::tests::keeps_the_contract"), REQUIRED)

    def test_a_required_name_shared_by_two_tests_fails(self):
        with self.assertRaisesRegex(VerificationError, "unique test names"):
            listed_tests(
                listing(
                    "a::tests::keeps_the_contract",
                    "b::tests::keeps_the_contract",
                    "a::tests::rejects_bad_input",
                ),
                REQUIRED,
            )

    def test_empty_or_duplicated_discovery_fails(self):
        with self.assertRaisesRegex(VerificationError, "empty or duplicated"):
            listed_tests("", REQUIRED)
        with self.assertRaisesRegex(VerificationError, "empty or duplicated"):
            listed_tests(listing("a::x", "a::x"), REQUIRED)

    def test_ignored_tests_are_matched_by_name_wherever_they_live(self):
        names = {"bridge::tests::real_cli_end_to_end", "core::tests::keeps_the_contract"}
        verify_ignored(names, {"bridge::tests::real_cli_end_to_end"}, IGNORED)
        moved = {"bridges::codex::real_cli_end_to_end", "core::tests::keeps_the_contract"}
        verify_ignored(moved, {"bridges::codex::real_cli_end_to_end"}, IGNORED)

    def test_a_newly_ignored_test_still_turns_ci_red(self):
        names = {"bridge::tests::real_cli_end_to_end", "core::tests::keeps_the_contract"}
        with self.assertRaisesRegex(VerificationError, "Ignored tests changed"):
            verify_ignored(
                names,
                {"bridge::tests::real_cli_end_to_end", "core::tests::keeps_the_contract"},
                IGNORED,
            )

    def test_a_declared_ignored_test_that_now_runs_fails(self):
        names = {"bridge::tests::real_cli_end_to_end"}
        with self.assertRaisesRegex(VerificationError, "Ignored tests changed"):
            verify_ignored(names, set(), IGNORED)

    def test_an_ignored_name_shared_by_two_tests_fails(self):
        names = {"a::real_cli_end_to_end", "b::real_cli_end_to_end"}
        with self.assertRaisesRegex(VerificationError, "unique test names"):
            verify_ignored(names, {"a::real_cli_end_to_end"}, IGNORED)

    def test_the_declared_lists_hold_bare_test_names(self):
        platform = script["PLATFORM_IGNORED"]
        every = set(script["REQUIRED_TESTS"]) | set(script["ALLOWED_IGNORED"])
        every |= {name for names in platform.values() for name in names}
        self.assertTrue(every)
        self.assertEqual([name for name in every if "::" in name], [])

    def test_every_workspace_library_brings_exactly_one_test_binary(self):
        select = script["select_test_binaries"]

        def artifact(name, executable, test=True, kind=("lib",)):
            return json.dumps(
                {
                    "reason": "compiler-artifact",
                    "target": {"name": name, "kind": list(kind)},
                    "profile": {"test": test},
                    "executable": executable,
                }
            )

        lines = [
            artifact("yeschoy_desktop_lib", "/t/app", kind=("staticlib", "cdylib", "rlib")),
            artifact("yeschoy_platform", "/t/platform"),
            artifact("yeschoy_platform", None, test=False),
            artifact("yeschoy-desktop", "/t/bin", kind=("bin",)),
            "not json",
        ]
        self.assertEqual(
            select("\n".join(lines)),
            {"yeschoy_desktop_lib": "/t/app", "yeschoy_platform": "/t/platform"},
        )
        with self.assertRaisesRegex(VerificationError, "yeschoy_desktop_lib"):
            select(artifact("yeschoy_platform", "/t/platform"))
        with self.assertRaisesRegex(VerificationError, "repeated"):
            select("\n".join(lines + [artifact("yeschoy_platform", "/t/again")]))

    def test_loopback_never_goes_through_a_proxy_while_tests_run(self):
        self.assertEqual(
            environment_for_tests({"PATH": "/bin"}),
            {"PATH": "/bin", "NO_PROXY": "127.0.0.1,localhost,::1"},
        )
        # 调用方自己的排除名单照旧生效，已经有的不重复加；小写的那个也认。
        kept = environment_for_tests({"NO_PROXY": "corp.example, localhost"})
        self.assertEqual(kept["NO_PROXY"], "corp.example,localhost,127.0.0.1,::1")
        lower = environment_for_tests({"no_proxy": "corp.example"})
        self.assertEqual(lower["NO_PROXY"], "corp.example,127.0.0.1,localhost,::1")
        # 通配已经是全都不走代理，不动它。
        self.assertEqual(environment_for_tests({"NO_PROXY": "*"}), {"NO_PROXY": "*"})

    def test_summary_still_rejects_filters_and_skips(self):
        ok = "test result: ok. 5 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished\n"
        verify_test_summary(ok, 5, 1)
        filtered = ok.replace("0 filtered out", "2 filtered out")
        with self.assertRaises(VerificationError):
            verify_test_summary(filtered, 5, 1)


if __name__ == "__main__":
    unittest.main()
