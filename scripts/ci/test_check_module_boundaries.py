from pathlib import Path
import runpy
import shutil
import tempfile
import unittest


script = runpy.run_path(str(Path(__file__).with_name("check_module_boundaries.py")))
blank = script["blank"]
production = script["production"]
crate_paths = script["crate_paths"]
ALLOWED = script["ALLOWED"]
CRATE_LAYERS = script["CRATE_LAYERS"]
APP_MODULES = script["APP_MODULES"]
FRAMEWORK_LAYER = script["FRAMEWORK_LAYER"]
cycles = script["_cycles"]
aliases = script["aliases"]
own_modules = script["own_modules"]
crate_problems = script["crate_problems"]
crate_cycle_problems = script["crate_cycle_problems"]
proxy_problems = script["proxy_problems"]


def paths(source: str) -> list[str]:
    return [path for _, path in crate_paths(production(blank(source)))]


class LexingTest(unittest.TestCase):
    def test_comments_and_strings_do_not_count(self):
        source = "\n".join(
            [
                "// crate::in_line_comment",
                "/* crate::in_block /* nested crate::deeper */ still */",
                'let a = "crate::in_string \\" crate::after_escape";',
                'let b = r#"crate::in_raw "quoted" "#;',
                'let c = b"crate::in_bytes";',
                "let d = '\"'; let e = crate::real::path;",
                "fn f<'a>(x: &'a str) -> &'a str { crate::also_real(x) }",
            ]
        )
        self.assertEqual(paths(source), ["real::path", "also_real"])

    def test_line_numbers_survive_blanking(self):
        source = '/* one\ntwo */\nlet s = "a\nb";\ncrate::here();\n'
        self.assertEqual(crate_paths(production(blank(source))), [(5, "here")])

    def test_use_groups_are_expanded(self):
        source = "use crate::{a::{b, c as d, self}, e, f::*, g::h::{i}};"
        self.assertEqual(paths(source), ["a::b", "a::c", "a", "e", "f", "g::h::i"])

    def test_macro_crate_paths_are_ignored(self):
        self.assertEqual(paths("macro_rules! m { () => { $crate::inner() } }"), [])

    def test_cfg_test_items_are_not_production(self):
        source = "\n".join(
            [
                "use crate::kept;",
                "#[cfg(test)]",
                "use crate::test_only_use;",
                "#[cfg(test)]",
                "mod tests { use crate::inside_tests; fn x() { crate::also_tests(); } }",
                "#[cfg(test)]",
                "mod external;",
                "fn after() { crate::kept_after(); }",
            ]
        )
        self.assertEqual(paths(source), ["kept", "kept_after"])

    def test_test_gated_items_in_other_spellings_are_not_production(self):
        source = "\n".join(
            [
                '#[cfg(all(test, not(target_os = "windows")))]',
                "mod tests { use crate::platform_tests; }",
                '#[cfg(any(test, feature = "test-support"))]',
                "pub fn helper() { crate::support_only(); }",
                '#[cfg(all(any(test, feature = "test-support"), unix))]',
                "pub mod test_support { use crate::unix_support; }",
                '#[cfg(any(target_os = "windows", test))]',
                "fn windows() { crate::still_production(); }",
            ]
        )
        self.assertEqual(paths(source), ["still_production"])


class RulesTest(unittest.TestCase):
    def test_allowed_layers_never_form_a_cycle_and_every_domain_layer_is_a_crate(self):
        self.assertEqual(cycles({layer: set(targets) for layer, targets in ALLOWED.items()}), [])
        self.assertEqual(set(CRATE_LAYERS.values()), set(ALLOWED) - {FRAMEWORK_LAYER})


class WorkspaceCratesTest(unittest.TestCase):
    LIB = (
        "\n".join(
            [
                "use yeschoy_registry as tool_registry;",
                "use yeschoy_platform::{legacy, logging as logging};",
                "use yeschoy_net as net_route;",
                "use serde::Serialize;",
                "#[cfg(test)]",
                "mod ipc_contract;",
            ]
            + [f"mod {m};" for m in sorted(APP_MODULES)]
        )
        + "\n"
    )

    @staticmethod
    def package(name: str, deps: list, where: str = "crates") -> dict:
        return {
            "id": name,
            "name": name,
            "manifest_path": f"/repo/{where}/{name}/Cargo.toml",
            "dependencies": [
                {"name": d, "kind": k}
                for d, k in (x if isinstance(x, tuple) else (x, None) for x in deps)
            ],
        }

    def clean(self) -> dict:
        packages = [
            self.package("yeschoy-registry", []),
            self.package("yeschoy-platform", ["log"]),
            self.package("yeschoy-net", ["yeschoy-platform", "reqwest"]),
            self.package(
                "yeschoy-catalog", ["yeschoy-net", "yeschoy-platform", ("yeschoy-station", "dev")]
            ),
            self.package(
                "yeschoy-station",
                ["yeschoy-catalog", "yeschoy-net", "yeschoy-platform", "yeschoy-registry"],
            ),
            self.package("yeschoy-credentials", ["yeschoy-platform", "yeschoy-registry"]),
            self.package(
                "yeschoy-bridges", ["yeschoy-catalog", "yeschoy-credentials", "yeschoy-net"]
            ),
            self.package(
                "yeschoy-tools",
                ["yeschoy-bridges", "yeschoy-catalog", "yeschoy-credentials", "yeschoy-platform"],
            ),
            self.package(
                "yeschoy-recovery",
                ["yeschoy-catalog", "yeschoy-credentials", "yeschoy-platform", "yeschoy-tools"],
            ),
            self.package(
                "yeschoy-install",
                ["yeschoy-platform", "yeschoy-registry", "yeschoy-station", "yeschoy-tools"],
            ),
            self.package(
                "yeschoy-activation",
                [
                    "yeschoy-bridges",
                    "yeschoy-catalog",
                    "yeschoy-credentials",
                    "yeschoy-install",
                    "yeschoy-net",
                    "yeschoy-platform",
                    "yeschoy-recovery",
                    "yeschoy-registry",
                    "yeschoy-station",
                    "yeschoy-tools",
                ],
            ),
            self.package("yeschoy-desktop", ["tauri"], where="apps/desktop/src-tauri"),
        ]
        return {"workspace_members": [p["id"] for p in packages], "packages": packages}

    def test_aliases_cover_the_three_spellings(self):
        self.assertEqual(
            aliases(self.LIB),
            {
                "tool_registry": "yeschoy-registry",
                "legacy": "yeschoy-platform",
                "logging": "yeschoy-platform",
                "net_route": "yeschoy-net",
            },
        )
        self.assertEqual(own_modules(self.LIB), set(APP_MODULES))

    def test_a_clean_workspace_passes_and_the_app_may_use_tauri(self):
        self.assertEqual(crate_problems(self.clean(), self.LIB), [])

    def test_upward_and_framework_dependencies_fail(self):
        meta = self.clean()
        platform = next(p for p in meta["packages"] if p["name"] == "yeschoy-platform")
        platform["dependencies"] += [
            {"name": "yeschoy-catalog", "kind": None},
            {"name": "tauri-plugin-updater", "kind": None},
        ]
        text = "\n".join(crate_problems(meta, self.LIB))
        self.assertIn("yeschoy-platform (platform) must not depend on yeschoy-catalog", text)
        self.assertIn("must not depend on tauri-plugin-updater", text)

    def test_unregistered_and_vanished_app_modules_fail(self):
        lib = self.LIB.replace("mod feedback;\n", "mod leaked_domain;\n")
        text = "\n".join(crate_problems(self.clean(), lib))
        self.assertIn("missing from APP_MODULES", text)
        self.assertIn("leaked_domain", text)
        self.assertIn("no longer exist: ['feedback']", text)

    def test_unlisted_and_vanished_crates_fail(self):
        meta = self.clean()
        meta["packages"] = [p for p in meta["packages"] if p["name"] != "yeschoy-net"]
        meta["packages"].append(self.package("yeschoy-new", []))
        meta["workspace_members"].append("yeschoy-new")
        text = "\n".join(crate_problems(meta, self.LIB))
        self.assertIn("yeschoy-new is missing from CRATE_LAYERS", text)
        self.assertIn("no longer exist: yeschoy-net", text)

    def test_bridges_credentials_tools_and_recovery_may_not_reach_station(self):
        for crate_name in (
            "yeschoy-bridges",
            "yeschoy-credentials",
            "yeschoy-tools",
            "yeschoy-recovery",
        ):
            meta = self.clean()
            pkg = next(p for p in meta["packages"] if p["name"] == crate_name)
            pkg["dependencies"].append({"name": "yeschoy-station", "kind": None})
            self.assertIn(
                f"{crate_name} ({CRATE_LAYERS[crate_name]}) must not depend on yeschoy-station (station)",
                "\n".join(crate_problems(meta, self.LIB)),
            )


class ProxyAndCyclesTest(unittest.TestCase):
    def write(self, files: dict) -> Path:
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        for rel, text in files.items():
            path = root / "crates" / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        return root

    def test_cycles_inside_a_crate_are_named_both_ways(self):
        files = {
            "yeschoy-x/src/lib.rs": "use yeschoy_y::outside;\npub mod a;\nmod b;\nmod c;\n",
            "yeschoy-x/src/a.rs": "use crate::b::thing;\nuse crate::outside::x;",
            "yeschoy-x/src/b.rs": "fn f() { crate::a::other(); }",
            "yeschoy-x/src/c.rs": "#[cfg(test)]\nmod tests { use crate::a::t; }",
        }
        root = self.write(files)
        pair = frozenset({"a", "b"})
        self.assertEqual(crate_cycle_problems(root, {"yeschoy-x": frozenset({pair})})[0], [])
        self.assertRegex(
            "\n".join(crate_cycle_problems(root, {})[0]),
            r"New module cycle inside yeschoy-x: \['a', 'b'\]",
        )
        (root / "crates/yeschoy-x/src/b.rs").write_text("", encoding="utf-8")
        text = "\n".join(
            crate_cycle_problems(root, {"yeschoy-x": frozenset({pair}), "gone": frozenset()})[0]
        )
        self.assertIn("no longer exists", text)
        self.assertIn("CRATE_CYCLES lists crates that no longer exist: gone", text)

    def test_only_whitelisted_bridges_may_reference_proxy(self):
        files = {
            "yeschoy-bridges/src/lib.rs": "mod proxy;\npub mod claude_bridge;\npub mod opencode_bridge;\n",
            "yeschoy-bridges/src/claude_bridge/chat.rs": "use crate::proxy::providers;",
            "yeschoy-bridges/src/opencode_bridge.rs": "fn ok() {}",
        }
        root = self.write(files)
        self.assertEqual(proxy_problems(root), [])
        (root / "crates/yeschoy-bridges/src/opencode_bridge.rs").write_text(
            "fn bad() { crate::proxy::touch(); }\n", encoding="utf-8"
        )
        self.assertIn("opencode_bridge.rs:1 references crate::proxy", "\n".join(proxy_problems(root)))


if __name__ == "__main__":
    unittest.main()
