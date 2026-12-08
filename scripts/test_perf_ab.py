#!/usr/bin/env python3
"""Exercise perf_ab.sh without task affinity or real benchmarks."""

import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("perf_ab.sh").resolve()
SUMMARY_HEADER = "rep,label,workload,addressed,p50_ms,p95_ms,p99_ms,alloc_calls,alloc_bytes"
BENCH_HEADER = "rss_peak_kib,alloc_bytes_per_tick,p99_ms,p50_ms,rss_spawn_delta_kib,alloc_calls_per_tick,p95_ms"
BENCH_ROW = "987,256.0,3.01,1.01,123,7.0,2.01"
BENCH_CSV = f"{BENCH_HEADER}\n{BENCH_ROW}\n"
UNINSTRUMENTED_HEADER = "p99_ms,p50_ms,p95_ms,alloc_calls_per_tick,alloc_bytes_per_tick"
WORKLOADS = (("move", 1000), ("move", 10000), ("combo", 10000), ("revoke", 10000), ("timers", 10000))


class PerfABTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.output = self.root / "out.csv"
        self.env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}", A_ARGS="", B_ARGS="")
        self.mock("taskset", '[ "$1" = -c ]\n[ "$2" = 4-6 ]\nshift 2\nexec "$@"')
        self.benchmark("a", BENCH_CSV)
        self.benchmark("b", BENCH_CSV)

    def mock(self, name, commands):
        path = self.root / name
        path.write_text(f"#!/bin/sh\nset -eu\n{commands}\n")
        path.chmod(0o700)

    def benchmark(self, name, csv, status=0):
        self.mock(name, f"printf '%s' {shlex.quote(csv)}\nexit {status}")

    def run_ab(self):
        return subprocess.run(
            ["sh", SCRIPT, self.output, "old", self.root / "a", "new", self.root / "b"],
            env=self.env, capture_output=True, text=True, timeout=10,
        )

    def test_selects_named_fields_and_preserves_empty_allocations(self):
        self.benchmark("b", f"{UNINSTRUMENTED_HEADER}\n6,4,5,,\n")
        result = self.run_ab()
        self.assertEqual(result.returncode, 0, result.stderr)
        expected = [SUMMARY_HEADER]
        for rep in range(1, 4):
            for workload, addressed in WORKLOADS:
                expected += [
                    f"{rep},old,{workload},{addressed},1.01,2.01,3.01,7.0,256.0",
                    f"{rep},new,{workload},{addressed},4,5,6,,",
                ]
        self.assertEqual(self.output.read_text().splitlines(), expected)

    def test_preserves_uninstrumented_na(self):
        self.benchmark("b", f"{UNINSTRUMENTED_HEADER}\n6,4,5,NA,NA\n")
        result = self.run_ab()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("1,new,move,1000,4,5,6,NA,NA", self.output.read_text().splitlines())

    def test_benchmark_failure_with_valid_stdout_keeps_original_status(self):
        self.benchmark("b", BENCH_CSV, status=17)
        result = self.run_ab()
        self.assertEqual(result.returncode, 17, result.stderr)
        self.assertIn("taskset/benchmark exited 17", result.stderr)
        self.assertEqual(self.output.read_text().splitlines(), [
            SUMMARY_HEADER, "1,old,move,1000,1.01,2.01,3.01,7.0,256.0",
        ])

    def test_taskset_failure_keeps_original_status(self):
        self.mock("taskset", "exit 23")
        result = self.run_ab()
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertIn("taskset/benchmark exited 23", result.stderr)
        self.assertEqual(self.output.read_text().splitlines(), [SUMMARY_HEADER])

    def test_rejects_missing_or_malformed_csv(self):
        cases = (
            ("", "missing benchmark CSV header"),
            (f"{BENCH_ROW}\n", "missing benchmark CSV header column p50_ms"),
            (f"{BENCH_HEADER}\n", "missing benchmark CSV data row"),
            (f"{UNINSTRUMENTED_HEADER}\n6,4,5,\n", "expected 5 fields, got 4"),
            (f"{UNINSTRUMENTED_HEADER},p50_ms\n6,4,5,7,8,4\n", "duplicate column p50_ms"),
            (f"{UNINSTRUMENTED_HEADER}\n6,,5,,\n", "invalid value for p50_ms"),
            (f"{BENCH_CSV}{BENCH_ROW}\n", "expected exactly one data row"),
        )
        for csv, diagnostic in cases:
            with self.subTest(diagnostic=diagnostic):
                self.benchmark("a", csv)
                result = self.run_ab()
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn(diagnostic, result.stderr)
                self.assertEqual(self.output.read_text().splitlines(), [SUMMARY_HEADER])


if __name__ == "__main__":
    unittest.main()
