"""依赖归类检查的回归：包名收敛与三类误分类。

重点是 `tool_in_runtime`——Q10 里 puppeteer-core 被塞进 dependencies 就是这一类，
它不会让任何测试变红，只能靠这条检查拦。
"""

from __future__ import annotations

import unittest

import check_dependency_hygiene as check


class PackageRootTests(unittest.TestCase):
    def test_plain_and_scoped_packages(self) -> None:
        self.assertEqual(check.package_root("vue"), "vue")
        self.assertEqual(check.package_root("@tauri-apps/api/menu"), "@tauri-apps/api")
        self.assertEqual(check.package_root("pinia/dist"), "pinia")

    def test_relative_and_alias_are_not_packages(self) -> None:
        for specifier in ("./x", "../y", "/abs/z", "@/stores/assistant", "~/types", "#internal"):
            self.assertIsNone(check.package_root(specifier), specifier)

    def test_builtins_and_pseudo_protocols_are_skipped(self) -> None:
        for specifier in ("fs", "path", "node:fs", "vite:asset", "virtual:thing"):
            self.assertIsNone(check.package_root(specifier), specifier)


class ExtractSpecifierTests(unittest.TestCase):
    def test_finds_static_dynamic_and_side_effect_imports(self) -> None:
        text = "\n".join(
            [
                'import puppeteer from "puppeteer-core";',
                'import { createPinia } from "pinia";',
                'import "@/styles/base.css";',
                'export { x } from "vue";',
                'const mod = await import("some-lib/sub");',
                'const legacy = require("legacy-module");',
            ]
        )
        found = check.extract_specifiers(text)
        self.assertIn("puppeteer-core", found)
        self.assertIn("pinia", found)
        self.assertIn("vue", found)
        self.assertIn("some-lib/sub", found)
        self.assertIn("legacy-module", found)

    def test_alias_import_is_extracted_then_dropped_by_package_root(self) -> None:
        found = check.extract_specifiers('import { a } from "@/services/api";')
        self.assertEqual(found, {"@/services/api"})
        self.assertIsNone(check.package_root("@/services/api"))


class ClassifyTests(unittest.TestCase):
    def test_tool_only_package_in_dependencies_is_an_error(self) -> None:
        # puppeteer-core 的历史位置
        result = check.classify(
            src_usage={"vue": {"src/App.vue"}},
            tool_usage={"puppeteer-core": {"scripts/verify_csp_candidate.mjs"}},
            deps={"vue", "puppeteer-core"},
            dev_deps=set(),
        )
        codes = {(e["package"], e["code"]) for e in result["errors"]}
        self.assertIn(("puppeteer-core", "tool_in_runtime"), codes)

    def test_runtime_package_only_in_dev_is_an_error(self) -> None:
        result = check.classify(
            src_usage={"pinia": {"src/stores/a.ts"}},
            tool_usage={},
            deps=set(),
            dev_deps={"pinia"},
        )
        self.assertEqual([e["code"] for e in result["errors"]], ["runtime_in_dev"])

    def test_runtime_package_missing_entirely_is_an_error(self) -> None:
        result = check.classify(
            src_usage={"vue": {"src/App.vue"}},
            tool_usage={},
            deps=set(),
            dev_deps=set(),
        )
        self.assertEqual([e["code"] for e in result["errors"]], ["runtime_missing"])

    def test_clean_layout_has_no_errors(self) -> None:
        result = check.classify(
            src_usage={"vue": {"src/App.vue"}},
            tool_usage={"puppeteer-core": {"scripts/x.mjs"}},
            deps={"vue"},
            dev_deps={"puppeteer-core"},
        )
        self.assertEqual(result["errors"], [])

    def test_unused_is_only_a_warning_and_skips_cli_packages(self) -> None:
        result = check.classify(
            src_usage={},
            tool_usage={},
            deps={"left-pad"},
            dev_deps={"typescript", "vue-tsc", "@types/node"},
        )
        self.assertEqual(result["errors"], [])
        self.assertEqual([w["package"] for w in result["warnings"]], ["left-pad"])


class DevOnlyGateTests(unittest.TestCase):
    TARGET = "src/components/PetLive2D.vue"

    def test_gated_reference_passes(self) -> None:
        texts = {
            self.TARGET: 'import "pixi.js";',
            "src/pages/PetWindow.vue": 'const P = import.meta.env.DEV ? import("@/components/PetLive2D.vue") : null;',
        }
        self.assertEqual(check.ungated_dev_only_refs(texts, {self.TARGET}), [])

    def test_ungated_reference_is_an_error(self) -> None:
        texts = {
            self.TARGET: "",
            "src/pages/PetWindow.vue": 'import P from "@/components/PetLive2D.vue";',
        }
        codes = [e["code"] for e in check.ungated_dev_only_refs(texts, {self.TARGET})]
        self.assertEqual(codes, ["dev_only_ungated"])

    def test_stale_list_entry_is_an_error(self) -> None:
        codes = [e["code"] for e in check.ungated_dev_only_refs({}, {self.TARGET})]
        self.assertEqual(codes, ["dev_only_missing"])


if __name__ == "__main__":
    unittest.main()
