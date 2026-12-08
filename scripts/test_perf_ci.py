"""Exercise the CI driver without timing-dependent assertions or real benchmarks."""

import contextlib
import csv
import io
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import perf_ci


def benchmark_row(workload, samples, instrumented=False):
    case, addressed, dispatch = workload
    counts = [addressed * count for count in perf_ci.COUNTS[case]]
    return dict(zip(perf_ci.FIELDS, map(str, (
        case, perf_ci.ACTORS, addressed, *counts, samples, 1, 2, 3, 812, 1024,
        "6.1" if instrumented else "NA", "1024.0" if instrumented else "NA",
        dispatch, perf_ci.WORKERS, samples if dispatch == "parallel" else 0, "single",
    ))))


def benchmark_csv(row):
    out = io.StringIO()
    writer = csv.DictWriter(out, list(reversed(row)))
    writer.writeheader()
    writer.writerow(row)
    return out.getvalue()


class ReportTest(unittest.TestCase):
    def test_reads_by_name_and_drops_instrumented_latency(self):
        workload = ("timers", 10_000, "parallel")
        measured = perf_ci.read_row(
            benchmark_csv(benchmark_row(workload, 5, instrumented=True)),
            "allocation", workload, 5,
        )
        self.assertEqual(measured["timer_fires"], "20000")
        self.assertEqual(measured["rss_peak_kib"], "1024")
        self.assertEqual(measured["alloc_calls_per_tick"], "6.1")
        self.assertEqual([measured[name] for name in perf_ci.LATENCY], ["NA"] * 3)

    def test_rejects_bad_schema_or_incorrect_measured_work(self):
        workload = ("move", 1_000, "parallel")
        examples = (
            ({"rss_peak_kib": "1.5"}, "invalid rss_peak_kib"),
            ({"p50_ms": "nan"}, "invalid p50_ms"),
            ({"p99_ms": "0.01"}, "P50 <= P95 <= P99"),
            ({"alloc_calls_per_tick": "0"}, "without perf-alloc"),
            ({"parallel_ticks": "0"}, "expected parallel_ticks=5"),
            ({"effects": "0"}, "expected effects=1000"),
        )
        for fields, error in examples:
            with self.subTest(fields=fields), self.assertRaisesRegex(ValueError, error):
                row = benchmark_row(workload, 5) | fields
                perf_ci.read_row(benchmark_csv(row), "latency", workload, 5)
        row = benchmark_row(workload, 5)
        del row["p50_ms"]
        with self.assertRaisesRegex(ValueError, "missing benchmark columns: p50_ms"):
            perf_ci.read_row(benchmark_csv(row), "latency", workload, 5)
        with self.assertRaisesRegex(ValueError, "invalid alloc_calls_per_tick"):
            perf_ci.read_row(benchmark_csv(benchmark_row(workload, 5)), "allocation", workload, 5)

    def test_reports_paired_delta_and_handles_zero_baseline(self):
        self.assertEqual(perf_ci.metric_cell("p50_ms", [50, 40, 60], [10, 40, 50]),
                         "40.000 → 50.000 (+20.0%)")
        self.assertEqual(perf_ci.metric_cell("p50_ms", [0.01], [0]),
                         "0.000 → 0.010 (n/a)")
        self.assertEqual(perf_ci.metric_cell("alloc_calls_per_tick", [6], [0]),
                         "0.0 → 6.0 (+6.0)")


class DriverTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.summary = root / "step-summary.md"
        self.output = root / "output"
        self.candidate, self.baseline = root / "candidate", root / "baseline"
        for path in (self.candidate, self.baseline):
            path.mkdir()
            for name in ("manifest.json", "latency", "allocation"):
                (path / name).touch()
        self.cli = [
            "--candidate-dir", str(self.candidate), "--manifest", str(self.candidate / "manifest.json"),
            "--output-dir", str(self.output), "--summary-file", str(self.summary),
            "--repetitions", "2", "--latency-samples", "11", "--allocation-samples", "7",
        ]
        self.workload = ("move", 1_000, "parallel")

    def test_runs_both_builds_and_alternates_base_candidate_order(self):
        def process(command, **_):
            binary = command[0]
            self.assertEqual(command[5], binary.parent / "manifest.json")
            self.assertEqual(command[6:], ["--dispatch", "parallel", "--workers", "2",
                                           "--executor", "single", "--min-actors", "64"])
            row = benchmark_row(self.workload, int(command[4]), binary.name == "allocation")
            return subprocess.CompletedProcess(command, 0, stdout=benchmark_csv(row))

        with patch.object(perf_ci, "WORKLOADS", (self.workload,)), \
             patch.object(perf_ci.subprocess, "run", side_effect=process), \
             contextlib.redirect_stdout(io.StringIO()):
            status = perf_ci.main(self.cli + [
                "--baseline-dir", str(self.baseline),
                "--baseline-manifest", str(self.baseline / "manifest.json"),
            ])
        self.assertEqual(status, 0)
        with (self.output / "measurements.csv").open(newline="") as fp:
            rows = list(csv.DictReader(fp))
        order = [(r["measurement"], r["rep"], r["revision"], r["samples"]) for r in rows]
        self.assertEqual(order, [
            (kind, rep, rev, samples)
            for kind, samples in (("latency", "11"), ("allocation", "7"))
            for rep, revisions in (("1", ("baseline", "candidate")), ("2", ("candidate", "baseline")))
            for rev in revisions
        ])
        self.assertIn("1.000 → 1.000 (+0.0%)", self.summary.read_text())
        self.assertIn("6.1 → 6.1 (+0.0)", self.summary.read_text())
        self.assertEqual(self.summary.read_text(), (self.output / "summary.md").read_text())

    def test_propagates_benchmark_failure_without_success_summary(self):
        error = subprocess.CalledProcessError(17, "latency")
        with patch.object(perf_ci.subprocess, "run", side_effect=error), \
             contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as stderr:
            status = perf_ci.main(self.cli)
        self.assertEqual(status, 17)
        self.assertIn("benchmark exited 17", stderr.getvalue())
        self.assertTrue((self.output / "measurements.csv").is_file())
        self.assertFalse(self.summary.exists())
        self.assertFalse((self.output / "summary.md").exists())


if __name__ == "__main__":
    unittest.main()
