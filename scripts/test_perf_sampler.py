"""性能采样器的纯函数回归：解析、归一、分段与判定。

这些用例只验证算术与口径，不启动应用、不读真实 GPU、不产生证据目录。
关键约束是「缺指标写 unknown，不写 0」——若哪天有人把它改成 0，
`test_summarize_all_unknown_is_not_zero` 与 `test_judge_without_baseline_is_unknown` 会先红。
"""

from __future__ import annotations

import tempfile
from pathlib import Path
import unittest

import perf_sampler as sampler


class ParseGpuTests(unittest.TestCase):
    def test_parses_noheader_csv(self) -> None:
        parsed = sampler.parse_gpu_csv("4606, 12227, 13\n")
        self.assertEqual(parsed, {"used": 4606.0, "total": 12227.0, "util": 13.0})

    def test_parses_float_formatted_values(self) -> None:
        parsed = sampler.parse_gpu_csv("4606.0, 12227.0, 13.0")
        self.assertEqual(parsed["used"], 4606.0)

    def test_not_supported_becomes_unknown_not_zero(self) -> None:
        parsed = sampler.parse_gpu_csv("[N/A], 12227, [Not Supported]")
        self.assertEqual(parsed["used"], sampler.UNKNOWN)
        self.assertEqual(parsed["util"], sampler.UNKNOWN)
        self.assertEqual(parsed["total"], 12227.0)

    def test_empty_output_is_unknown(self) -> None:
        parsed = sampler.parse_gpu_csv("\n\n")
        self.assertEqual(parsed, {"used": sampler.UNKNOWN, "total": sampler.UNKNOWN, "util": sampler.UNKNOWN})

    def test_short_row_is_unknown(self) -> None:
        parsed = sampler.parse_gpu_csv("4606, 12227")
        self.assertEqual(parsed["used"], sampler.UNKNOWN)


class NumOrUnknownTests(unittest.TestCase):
    def test_rounds_floats(self) -> None:
        self.assertEqual(sampler.num_or_unknown(3.14159), 3.1)

    def test_none_and_strings_are_unknown(self) -> None:
        for raw in (None, "12", "", object()):
            self.assertEqual(sampler.num_or_unknown(raw), sampler.UNKNOWN)

    def test_bool_is_not_a_metric(self) -> None:
        # True 在 Python 里是 int，若不拦会被当成 1 MiB
        self.assertEqual(sampler.num_or_unknown(True), sampler.UNKNOWN)


class NormalizeCpuTests(unittest.TestCase):
    def test_single_core_saturates_at_share_of_total(self) -> None:
        # 一个线程跑满 = 100% 单核 ÷ 逻辑核数
        self.assertEqual(sampler.normalize_cpu_pct(100.0, 4), 25.0)

    def test_full_machine_is_hundred(self) -> None:
        self.assertEqual(sampler.normalize_cpu_pct(1600.0, 16), 100.0)

    def test_zero_cores_is_unknown(self) -> None:
        self.assertEqual(sampler.normalize_cpu_pct(100.0, 0), sampler.UNKNOWN)


class SummarizeTests(unittest.TestCase):
    def test_skips_unknown_but_keeps_numbers(self) -> None:
        rows = [
            {"app_rss_mib": 100.0, "gpu_mem_used_mib": sampler.UNKNOWN},
            {"app_rss_mib": 300.0, "gpu_mem_used_mib": 4606.0},
        ]
        stats = sampler.summarize(rows)
        self.assertEqual(stats["app_rss_mib"]["peak"], 300.0)
        self.assertEqual(stats["app_rss_mib"]["mean"], 200.0)
        self.assertEqual(stats["app_rss_mib"]["samples"], 2)
        self.assertEqual(stats["gpu_mem_used_mib"]["samples"], 1)
        self.assertEqual(stats["gpu_mem_used_mib"]["peak"], 4606.0)

    def test_all_unknown_is_not_zero(self) -> None:
        stats = sampler.summarize([{"gpu_mem_used_mib": sampler.UNKNOWN}])
        self.assertIsNone(stats["gpu_mem_used_mib"]["peak"])
        self.assertIsNone(stats["gpu_mem_used_mib"]["mean"])
        self.assertEqual(stats["gpu_mem_used_mib"]["samples"], 0)


class SceneSegmentTests(unittest.TestCase):
    def test_splits_by_scene_and_reports_duration(self) -> None:
        rows = [
            {"scene": "待机", "elapsed_s": 0.0},
            {"scene": "待机", "elapsed_s": 1.0},
            {"scene": "推理", "elapsed_s": 2.0},
            {"scene": "推理", "elapsed_s": 5.0},
            {"scene": "待机", "elapsed_s": 6.0},
        ]
        segments = sampler.scene_segments(rows)
        self.assertEqual([seg["scene"] for seg in segments], ["待机", "推理", "待机"])
        self.assertEqual([seg["samples"] for seg in segments], [2, 2, 1])
        self.assertEqual(segments[1]["durationSeconds"], 3.0)
        self.assertEqual(segments[2]["durationSeconds"], 0.0)


class JudgeTests(unittest.TestCase):
    def test_without_gpu_peak_is_unknown(self) -> None:
        verdict, detail = sampler.judge(None, 1000.0, 3815)
        self.assertEqual(verdict, "unknown")
        self.assertIn("显存采样", detail)

    def test_without_baseline_is_unknown_not_pass(self) -> None:
        verdict, detail = sampler.judge(4606.0, None, 3815)
        self.assertEqual(verdict, "unknown")
        self.assertIn("基线", detail)

    def test_delta_under_threshold_is_within(self) -> None:
        verdict, detail = sampler.judge(4606.0, 1000.0, 3815)
        self.assertEqual(verdict, "within")
        self.assertIn("3606.0", detail)

    def test_delta_over_threshold_is_over(self) -> None:
        verdict, _ = sampler.judge(9000.0, 1000.0, 3815)
        self.assertEqual(verdict, "over")

    def test_threshold_is_inclusive_at_boundary(self) -> None:
        self.assertEqual(sampler.judge(4815.0, 1000.0, 3815)[0], "within")

    def test_negative_delta_names_the_noise_instead_of_claiming_gain(self) -> None:
        verdict, detail = sampler.judge(4550.0, 4558.0, 3815)
        self.assertEqual(verdict, "within")
        self.assertIn("噪声", detail)


class ReadSceneTests(unittest.TestCase):
    def test_missing_marker_falls_back(self) -> None:
        self.assertEqual(sampler.read_scene(Path("no-such-marker.txt"), "待机"), "待机")

    def test_first_non_empty_line_wins_and_bom_is_stripped(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            marker = Path(tmp) / "scene.txt"
            marker.write_text("\ufeff\n\n推理\n待机\n", encoding="utf-8")
            self.assertEqual(sampler.read_scene(marker, "兜底"), "推理")


class CsvContractTests(unittest.TestCase):
    def test_columns_cover_the_documented_metrics(self) -> None:
        for column in (
            "timestamp",
            "elapsed_s",
            "scene",
            "gpu_mem_used_mib",
            "app_rss_mib",
            "app_cpu_pct_of_total",
            "webview_count",
        ):
            self.assertIn(column, sampler.CSV_COLUMNS)

    def test_numeric_columns_are_a_subset_of_header(self) -> None:
        for column in sampler.NUMERIC_COLUMNS:
            self.assertIn(column, sampler.CSV_COLUMNS)


if __name__ == "__main__":
    unittest.main()
