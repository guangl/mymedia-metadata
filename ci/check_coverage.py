"""Reject incomplete LLVM data and unverified scenarios, including new API errors."""

import itertools
import json
import os
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
METRICS = {"lines": "行", "functions": "函数", "branches": "分支"}
RAW_METRICS = {**METRICS, "regions": "代码区域", "instantiations": "泛型实例"}


def source_lines(lcov):
    lines = {}
    current = None
    for row in lcov.splitlines():
        if row.startswith("SF:"):
            current = lines.setdefault(Path(row[3:]).resolve(), {})
        elif row.startswith("DA:"):
            n, count = map(int, row[3:].split(",")[:2])
            if current is None or n <= 0 or count < 0:
                raise ValueError(f"无效的 LCOV 行记录 {row}")
            current[n] = current.get(n, 0) + count
        elif row == "end_of_record":
            current = None
    return lines


def mapped_lines(segments):
    """Cross-check DA records against the independently exported LLVM regions."""
    expected = set()
    for current, following in itertools.pairwise(segments):
        line, _, count, mapped, entry, gap = current
        if count < 0:
            raise ValueError("LLVM 行计数不能为负数")
        if mapped and not gap:
            if entry:
                expected.add(line)
            expected.update(range(line + 1, following[0] + 1))
    return expected


def measure(root, report, lcov):
    sources = {
        p.resolve()
        for base in ("src", "providers/src")
        for p in (root / base).rglob("*.rs")
        if p.name != "tests.rs"
    }
    files = {Path(f["filename"]).resolve(): f for f in report["files"]}
    lines = source_lines(lcov)
    missing = sources - (files.keys() & lines.keys())
    if not sources or missing:
        raise ValueError(f"LLVM 报告缺少生产源码 {sorted(missing)}")
    totals = {name: [0, 0] for name in METRICS}
    for path in sorted(sources):
        unit = files[path]
        counts = lines[path]
        if counts.keys() != mapped_lines(unit["segments"]):
            raise ValueError(f"{path} 的 LLVM 与 LCOV 行清单不一致")
        functions = unit["summary"]["functions"]
        # The same code is linked into both test harnesses and the executable.
        # Keep one counter per source line and per side of each full branch span.
        outcomes = {}
        for start, column, end, last, yes, no, *_ in unit["branches"]:
            if min(yes, no) < 0:
                raise ValueError(f"{path} 分支次数不能为负数")
            pair = outcomes.setdefault((start, column, end, last), [0, 0])
            pair[0] += yes
            pair[1] += no
        if 2 * len(outcomes) != unit["summary"]["branches"]["count"]:
            raise ValueError(f"{path} 分支清单不完整")
        for number, value in counts.items():
            if not value:
                print(f"{path.relative_to(root)}:{number} 未执行")
        for (line, column, _, _), (yes, no) in outcomes.items():
            if not yes or not no:
                print(
                    f"{path.relative_to(root)}:{line}:{column} 分支次数 true={yes}, false={no}"
                )
        measures = {
            "lines": (sum(v > 0 for v in counts.values()), len(counts)),
            "branches": (
                sum(v > 0 for pair in outcomes.values() for v in pair),
                len(outcomes) * 2,
            ),
            "functions": (functions["covered"], functions["count"]),
        }
        for name, (hit, count) in measures.items():
            if not (0 <= hit <= count) or (name != "branches" and not count):
                raise ValueError(f"{path} 缺少覆盖数据")
            totals[name][0] += hit
            totals[name][1] += count
    return totals


def scenarios(root, log):
    expected = json.loads((root / "ci/scenarios.json").read_text())
    if not expected or len(expected) != len(set(expected)):
        raise ValueError("场景清单为空或有重复项")
    passed = set(
        re.findall(r"^test ([\w:]+)(?: - should panic)? \.\.\. ok$", log, re.MULTILINE)
    )
    passed.update(re.findall(r"^SCENARIO ([\w.]+)$", log, re.MULTILINE))
    missing = set(expected) - passed
    if missing:
        print(f"未验证场景 {sorted(missing)}。请补充断言并确认用例已执行。")
    return [len(expected) - len(missing), len(expected)]


def raw_metrics(report):
    """Keep LLVM's own denominators, even when merging spans would pass."""
    metrics = {}
    for key in RAW_METRICS:
        if key not in report["totals"] or any(
            key not in unit["summary"] for unit in report["files"]
        ):
            raise ValueError(f"LLVM 原始报告缺少 {key}")
        total = report["totals"][key]
        hit, count = total["covered"], total["count"]
        files = [unit["summary"][key] for unit in report["files"]]
        if any(not 0 <= item["covered"] <= item["count"] for item in files):
            raise ValueError(f"LLVM 原始文件计数无效 {key}")
        if (hit, count) != (
            sum(item["covered"] for item in files),
            sum(item["count"] for item in files),
        ):
            raise ValueError(f"LLVM 原始汇总与文件计数不一致 {key}")
        metrics[key] = [hit, count]
    return metrics


def verify(metrics, prefix=""):
    ok = True
    for name, (hit, count) in metrics.items():
        complete = count > 0 and hit == count
        # Never use rounded percentages for the gate or label a partial result as 100%.
        label = "100%" if complete else "未达 100%"
        line = f"{prefix}{RAW_METRICS.get(name, '场景')}覆盖率 {hit}/{count}（{label}）"
        print(line)
        if summary := os.getenv("GITHUB_STEP_SUMMARY"):
            with Path(summary).open("a") as output:
                print(f"- {line}", file=output)
        ok &= complete
    if not ok:
        raise ValueError(
            "覆盖率不足或分母为零。请检查分支插桩、缺失场景和未执行的源代码。"
        )


def main():
    directory = ROOT / "coverage"
    (report,) = json.loads((directory / "llvm.json").read_text())["data"]
    verify(raw_metrics(report), "LLVM 原始")
    metrics = measure(ROOT, report, (directory / "llvm.lcov").read_text())
    metrics["scenarios"] = scenarios(ROOT, (directory / "tests.log").read_text())
    verify(metrics)


if __name__ == "__main__":
    main()
