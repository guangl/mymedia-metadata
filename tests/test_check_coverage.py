"""Regression checks for merged counters and missing report data."""

import io
import os
import tempfile
import unittest
from contextlib import redirect_stdout
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

from ci.check_coverage import measure, raw_metrics, scenarios, verify


class CoverageChecks(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        path = self.root / "providers/src/lib.rs"
        path.parent.mkdir(parents=True)
        path.touch()
        self.lcov = f"SF:{path}\nDA:1,2\nDA:2,1\nend_of_record\n"
        self.unit = {
            "filename": str(path),
            "summary": {
                "regions": {"covered": 4, "count": 4},
                "instantiations": {"covered": 2, "count": 2},
                "lines": {"covered": 2, "count": 2},
                "functions": {"covered": 1, "count": 1},
                "branches": {"covered": 2, "count": 2},
            },
            "branches": [[1, 3, 1, 7, 1, 0], [1, 3, 1, 7, 0, 2]],
            "segments": [[1, 1, 2, True, True, False], [2, 1, 0, False, False, False]],
        }

    def metrics(self):
        return measure(self.root, {"files": [self.unit]}, self.lcov)

    @patch.dict(os.environ, GITHUB_STEP_SUMMARY="")
    def test_raw_miss_fails_even_when_source_positions_pass(self):
        for key in ("lines", "branches", "functions", "regions", "instantiations"):
            unit = deepcopy(self.unit)
            unit["summary"][key]["covered"] -= 1
            report = {"totals": unit["summary"], "files": [unit]}
            with self.subTest(key=key), redirect_stdout(io.StringIO()):
                if key != "functions":
                    verify(measure(self.root, report, self.lcov))
                with self.assertRaisesRegex(ValueError, "覆盖率不足"):
                    verify(raw_metrics(report), "LLVM 原始")

    @patch.dict(os.environ, GITHUB_STEP_SUMMARY="")
    def test_reject_missing_empty_or_rounded_raw_metrics(self):
        for key in ("regions", "instantiations"):
            for summary in (
                None,
                {"covered": 0, "count": 0},
                {"covered": 99999, "count": 100000, "percent": 100},
            ):
                unit = deepcopy(self.unit)
                if summary is None:
                    del unit["summary"][key]
                else:
                    unit["summary"][key] = summary
                report = {"totals": unit["summary"], "files": [unit]}
                with (
                    self.subTest(key=key, summary=summary),
                    redirect_stdout(io.StringIO()),
                    self.assertRaises(ValueError),
                ):
                    verify(raw_metrics(report), "LLVM 原始")

    def test_reject_inconsistent_llvm_totals(self):
        totals = deepcopy(self.unit["summary"])
        totals["lines"]["count"] += 1
        with self.assertRaisesRegex(ValueError, "原始汇总与文件计数不一致"):
            raw_metrics({"files": [self.unit], "totals": totals})

    def test_merge_only_identical_branch_spans(self):
        self.assertEqual(self.metrics()["branches"], [2, 2])
        self.unit["branches"][1][3] = 8
        with self.assertRaises(ValueError):
            self.metrics()

    def test_missing_file_or_line_is_an_error(self):
        original = self.lcov
        self.lcov = self.lcov.replace("DA:2,1\n", "")
        with self.assertRaises(ValueError):
            self.metrics()
        self.lcov = original
        (self.root / "src").mkdir()
        (self.root / "src/main.rs").touch()
        with self.assertRaises(ValueError):
            self.metrics()

    def test_unhit_lines_outcomes_and_scenarios_each_block_the_gate(self):
        (self.root / "ci").mkdir()
        (self.root / "ci/scenarios.json").write_text('["example"]')
        self.unit["branches"][1][-1] = 0
        self.lcov = self.lcov.replace("DA:2,1", "DA:2,0")
        with (
            redirect_stdout(io.StringIO()),
            patch.dict(os.environ, GITHUB_STEP_SUMMARY=""),
        ):
            metrics = self.metrics()
            metrics["scenarios"] = scenarios(self.root, "test example ... ignored")
            for key in ("lines", "branches", "scenarios"):
                with self.subTest(key=key), self.assertRaises(ValueError):
                    verify({key: metrics[key]})


if __name__ == "__main__":
    unittest.main()
