from pathlib import Path
import runpy
import shutil
import tempfile
import unittest


script = runpy.run_path(str(Path(__file__).with_name("check_module_boundaries.py")))
blank = script["blank"]
production = script["production"]
crate_paths = script["crate_paths"]
collect = script["collect"]
analyse = script["analyse"]
problems = script["problems"]
permitted = script["permitted"]
LAYERS = script["LAYERS"]
ALLOWED = script["ALLOWED"]
EXCEPTIONS = script["EXCEPTIONS"]
cycles = script["_cycles"]
aliases = script["aliases"]
crate_problems = script["crate_problems"]
crate_cycle_problems = script["crate_cycle_problems"]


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
                "let c = b\"crate::in_bytes\";",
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
                "#[cfg(all(test, not(target_os = \"windows\")))]",
                "mod tests { use crate::platform_tests; }",
                "#[cfg(any(test, feature = \"test-support\"))]",
                "pub fn helper() { crate::support_only(); }",
                "#[cfg(all(any(test, feature = \"test-support\"), unix))]",
                "pub mod test_support { use crate::unix_support; }",
                "#[cfg(any(target_os = \"windows\", test))]",
                "fn windows() { crate::still_production(); }",
            ]
        )
        self.assertEqual(paths(source), ["still_production"])


class RulesTest(unittest.TestCase):
    def test_allowed_layers_never_form_a_cycle(self):
        self.assertEqual(set(ALLOWED), set(LAYERS))
        self.assertEqual(cycles({layer: set(targets) for layer, targets in ALLOWED.items()}), [])

    def test_exceptions_name_real_layers_and_are_not_already_allowed(self):
        for source, target in EXCEPTIONS:
            self.assertIn(source, LAYERS)
            self.assertIn(target, LAYERS)
            self.assertNotIn(target, ALLOWED[source])

    def test_no_layer_has_an_exception_left(self):
        # 允许表就是全部规则：转发贴设备凭据改成注入的 UpstreamAuth 之后，桥碰站点层的
        # 任何东西都算违规，包括原来放行的 upstream_auth。
        self.assertEqual(EXCEPTIONS, {})
        self.assertFalse(permitted("bridges", "station", "upstream_auth::attach"))
        self.assertFalse(permitted("bridges", "station", "account_v2::app_token::attach"))
        self.assertTrue(permitted("app", "station", "upstream_auth::attach"))
    def test_upward_references_are_violations(self):
        self.assertTrue(permitted("tools", "bridges", "local_bridge::is_port_busy"))
        self.assertFalse(permitted("bridges", "tools", "tool_adapters::AdapterFailure"))
        self.assertFalse(permitted("platform", "tools", "tool_adapters::user_home"))


class RatchetTest(unittest.TestCase):
    def tree(self, files: dict[str, str]) -> Path:
        root = Path(tempfile.mkdtemp(prefix="boundaries-"))
        for rel, text in files.items():
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        self.addCleanup(shutil.rmtree, root)
        return root

    def report(self, files: dict[str, str]) -> dict:
        return analyse(*collect(self.tree(files)))

    def test_new_and_fixed_violations_both_fail(self):
        modules = sorted(m for members in LAYERS.values() for m in members)
        lib = "".join(f"mod {m};\n" for m in modules)
        files = {"lib.rs": lib, **{f"{m}.rs": "" for m in modules}}
        files["legacy.rs"] = "fn home() { crate::tool_adapters::user_home(); }"
        report = self.report(files)
        self.assertEqual(list(report["violations"]), ["legacy -> tool_adapters"])
        self.assertEqual(problems(report, frozenset({"legacy -> tool_adapters"}), frozenset()), [])
        self.assertRegex(
            "\n".join(problems(report, frozenset(), frozenset())), "New boundary violation legacy"
        )
        files["legacy.rs"] = ""
        fixed = self.report(files)
        self.assertRegex(
            "\n".join(problems(fixed, frozenset({"legacy -> tool_adapters"}), frozenset())),
            "still listed",
        )

    def test_unregistered_and_vanished_modules_fail(self):
        modules = sorted(m for members in LAYERS.values() for m in members)
        present = [m for m in modules if m != "net_route"] + ["brand_new"]
        files = {"lib.rs": "".join(f"mod {m};\n" for m in present)}
        files.update({f"{m}.rs": "" for m in present})
        text = "\n".join(problems(self.report(files), frozenset(), frozenset()))
        self.assertIn("missing from LAYERS: ['brand_new']", text)
        self.assertIn("no longer exist: ['net_route']", text)

    def test_path_mounted_files_and_test_only_modules(self):
        modules = sorted(m for members in LAYERS.values() for m in members)
        lib = "".join(f"mod {m};\n" for m in modules) + "#[cfg(test)]\nmod contract;\n"
        files = {"lib.rs": lib, **{f"{m}.rs": "" for m in modules}}
        files["storage.rs"] = '#[path = "storage_helper.rs"]\nmod helper;\n'
        files["storage_helper.rs"] = "fn x() { crate::tool_activation::anything(); }"
        files["contract.rs"] = "fn y() { crate::tool_activation::anything(); }"
        self.assertEqual(list(self.report(files)["violations"]), ["storage -> tool_activation"])

    def test_only_the_app_layer_may_use_tauri(self):
        modules = sorted(m for members in LAYERS.values() for m in members)
        files = {"lib.rs": "".join(f"mod {m};\n" for m in modules), **{f"{m}.rs": "" for m in modules}}
        files["native_shell.rs"] = "use tauri::AppHandle;\n#[tauri::command]\nfn f() {}"
        files["station_connect.rs"] = "\n".join(
            [
                "// tauri::AppHandle in a comment",
                'const S: &str = "tauri::Emitter";',
                "#[cfg(test)]",
                "mod tests { use tauri::Manager; }",
            ]
        )
        self.assertEqual(self.report(files)["framework_outside_app"], {})
        files["station_connect.rs"] = "fn x() {\n    tauri::async_runtime::spawn(async {});\n}"
        files["manual_locations.rs"] = "use tauri_plugin_dialog::DialogExt;"
        report = self.report(files)
        self.assertEqual(
            report["framework_outside_app"],
            {"manual_locations": ["manual_locations.rs:1"], "station_connect": ["station_connect.rs:2"]},
        )
        self.assertRegex(
            "\n".join(problems(report, frozenset(), frozenset())),
            r"station_connect uses Tauri \(station_connect.rs:2\)",
        )

    def test_intra_layer_cycles_are_named_both_ways(self):
        modules = sorted(m for members in LAYERS.values() for m in members)
        files = {"lib.rs": "".join(f"mod {m};\n" for m in modules), **{f"{m}.rs": "" for m in modules}}
        files["model_catalog.rs"] = "use crate::provider_presets::x;"
        files["provider_presets.rs"] = "use crate::model_catalog::y;"
        report = self.report(files)
        pair = frozenset({"model_catalog", "provider_presets"})
        self.assertEqual(problems(report, frozenset(), frozenset({pair})), [])
        self.assertRegex("\n".join(problems(report, frozenset(), frozenset())), "New intra-layer cycle")
        files["provider_presets.rs"] = ""
        self.assertRegex(
            "\n".join(problems(self.report(files), frozenset(), frozenset({pair}))),
            "no longer exists",
        )


class WorkspaceCratesTest(unittest.TestCase):
    LIB = "\n".join(
        [
            "use yeschoy_registry as tool_registry;",
            "use yeschoy_platform::{legacy, logging as logging};",
            "use yeschoy_net::net_route;",
            "use serde::Serialize;",
            "mod lib_local;",
        ]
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

    def test_an_alias_from_the_wrong_crate_fails(self):
        lib = "use yeschoy_net::legacy;"
        self.assertRegex("\n".join(crate_problems(self.clean(), lib)), "LAYERS puts it in platform")

    def test_unlisted_and_vanished_crates_fail(self):
        meta = self.clean()
        meta["packages"] = [p for p in meta["packages"] if p["name"] != "yeschoy-net"]
        meta["packages"].append(self.package("yeschoy-new", []))
        meta["workspace_members"].append("yeschoy-new")
        text = "\n".join(crate_problems(meta, ""))
        self.assertIn("yeschoy-new is missing from CRATE_LAYERS", text)
        self.assertIn("no longer exist: yeschoy-net", text)

    def test_bridges_may_not_reach_the_station_crate(self):
        meta = self.clean()
        bridges = next(p for p in meta["packages"] if p["name"] == "yeschoy-bridges")
        bridges["dependencies"].append({"name": "yeschoy-station", "kind": None})
        self.assertIn(
            "yeschoy-bridges (bridges) must not depend on yeschoy-station (station)",
            "\n".join(crate_problems(meta, self.LIB)),
        )

    def test_credentials_may_not_reach_the_station_crate(self):
        meta = self.clean()
        credentials = next(p for p in meta["packages"] if p["name"] == "yeschoy-credentials")
        credentials["dependencies"].append({"name": "yeschoy-station", "kind": None})
        self.assertIn(
            "yeschoy-credentials (credentials) must not depend on yeschoy-station (station)",
            "\n".join(crate_problems(meta, self.LIB)),
        )

    def test_tools_may_not_reach_the_station_crate(self):
        meta = self.clean()
        adapters = next(p for p in meta["packages"] if p["name"] == "yeschoy-tools")
        adapters["dependencies"].append({"name": "yeschoy-station", "kind": None})
        self.assertIn(
            "yeschoy-tools (tools) must not depend on yeschoy-station (station)",
            "\n".join(crate_problems(meta, self.LIB)),
        )


class CrateCyclesTest(unittest.TestCase):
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
            "yeschoy-x/src/lib.rs": "use yeschoy_y::outside;\npub mod a;\npub mod b;\nmod c;\n",
            "yeschoy-x/src/a.rs": "use crate::b::thing;\nuse crate::outside::x;",
            "yeschoy-x/src/b.rs": "fn f() { crate::a::other(); }",
            "yeschoy-x/src/c.rs": "#[cfg(test)]\nmod tests { use crate::a::t; }",
        }
        root = self.write(files)
        pair = frozenset({"a", "b"})
        self.assertEqual(crate_cycle_problems(root, {"yeschoy-x": frozenset({pair})}), [])
        self.assertRegex(
            "\n".join(crate_cycle_problems(root, {})), r"New module cycle inside yeschoy-x: \['a', 'b'\]"
        )
        (root / "crates/yeschoy-x/src/b.rs").write_text("", encoding="utf-8")
        text = "\n".join(crate_cycle_problems(root, {"yeschoy-x": frozenset({pair}), "gone": frozenset()}))
        self.assertIn("no longer exists", text)
        self.assertIn("CRATE_CYCLES lists crates that no longer exist: gone", text)


if __name__ == "__main__":
    unittest.main()
