"""Regression checks for merged counters and missing report data."""

import io
import os
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

from check_coverage import measure, scenarios, verify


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
                "functions": {"covered": 1, "count": 1},
                "branches": {"count": 2},
            },
            "branches": [[1, 3, 1, 7, 1, 0], [1, 3, 1, 7, 0, 2]],
            "segments": [[1, 1, 2, True, True, False], [2, 1, 0, False, False, False]],
        }

    def metrics(self):
        return measure(self.root, {"files": [self.unit]}, self.lcov)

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
