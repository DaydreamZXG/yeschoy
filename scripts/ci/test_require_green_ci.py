from pathlib import Path
import runpy
import unittest

script = runpy.run_path(str(Path(__file__).with_name("require_green_ci.py")))
problems = script["problems"]
REQUIRED = script["REQUIRED"]
CI = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "ci.yml"


def run(name, status="completed", conclusion="success", ident=1):
    return {"id": ident, "name": name, "status": status, "conclusion": conclusion}


def payload(*runs):
    return {"total_count": len(runs), "check_runs": list(runs)}


def green():
    return [
        run("stale"),
        run("Current desktop renderer"),
        *[run(name, ident=index + 10) for index, name in enumerate(REQUIRED)],
    ]


class RequireGreenCiTest(unittest.TestCase):
    def test_both_native_legs_green_passes(self):
        self.assertEqual(problems(payload(*green())), [])

    def test_a_failed_leg_blocks(self):
        runs = green()
        runs[2] = run(REQUIRED[0], conclusion="failure", ident=10)
        found = problems(payload(*runs))
        self.assertEqual(len(found), 1)
        self.assertIn("failure", found[0])
        self.assertIn(REQUIRED[0], found[0])

    def test_a_leg_still_running_blocks(self):
        runs = green()
        runs[3] = run(REQUIRED[1], status="in_progress", conclusion=None, ident=11)
        found = problems(payload(*runs))
        self.assertEqual(len(found), 1)
        self.assertIn("还没跑完", found[0])

    def test_a_missing_leg_blocks(self):
        # CI 没在这个提交上跑过，或者检查改了名：都不能放行。
        self.assertEqual(len(problems(payload(run("stale")))), len(REQUIRED))
        self.assertEqual(len(problems(payload(*green()[:3]))), 1)

    def test_a_rerun_counts_by_its_latest_result(self):
        runs = green() + [run(REQUIRED[0], conclusion="failure", ident=5)]
        self.assertEqual(problems(payload(*runs)), [])
        runs = green() + [run(REQUIRED[0], conclusion="failure", ident=99)]
        self.assertEqual(len(problems(payload(*runs))), 1)

    def test_an_optional_native_leg_may_be_absent_but_not_red(self):
        optional = "Native tests (macOS Intel)"
        self.assertEqual(problems(payload(*green(), run(optional, ident=30))), [])
        found = problems(payload(*green(), run(optional, conclusion="failure", ident=30)))
        self.assertEqual(len(found), 1)
        self.assertIn(optional, found[0])
        # 还在跑的可选腿不拦。
        running = run(optional, status="queued", conclusion=None, ident=30)
        self.assertEqual(problems(payload(*green(), running)), [])

    def test_unexpected_responses_block_rather_than_pass(self):
        self.assertEqual(len(problems({})), 1)
        self.assertEqual(len(problems([])), 1)
        self.assertEqual(len(problems({"check_runs": "nope"})), 1)
        # 检查数超过一页：没有分页，宁可拦下。
        self.assertEqual(len(problems({"total_count": 150, "check_runs": green()})), 1)

    def test_required_names_still_match_ci_yml(self):
        text = CI.read_text(encoding="utf-8")
        self.assertIn("name: Native tests (${{ matrix.platform }})", text)
        for name in REQUIRED:
            platform = name[len("Native tests (") : -1]
            self.assertIn(f'"platform":"{platform}"', text)


if __name__ == "__main__":
    unittest.main()
