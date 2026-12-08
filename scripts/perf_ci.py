#!/usr/bin/env python3
"""Run Release Actor Runtime benchmarks and report same-runner PR comparisons."""

import argparse
import csv
import io
import json
import math
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
import sys


ACTORS = 10_000
WORKERS = 2
MIN_ACTORS = 64
MANIFEST = Path(__file__).resolve().parents[1] / "assets/demo/manifest.json"
# All non-idle cases do real work. Counts below are per addressed Actor.
COUNTS = {
    "idle": (0, 0, 0, 0),
    "move": (0, 1, 0, 1),
    "combo": (0, 2, 0, 2),
    "revoke": (1, 0, 0, 2),
    "timers": (0, 0, 2, 2),
}
WORKLOADS = (("idle", 0, "serial"),) + tuple(
    (case, addressed, dispatch)
    for case, addressed in (
        ("move", 1_000), ("move", 10_000), ("combo", 10_000), ("revoke", 10_000),
        ("timers", 1_000), ("timers", 10_000),
    )
    for dispatch in ("serial", "parallel")
)
LATENCY = ("p50_ms", "p95_ms", "p99_ms")
ALLOCATION = ("alloc_calls_per_tick", "alloc_bytes_per_tick")
RSS = ("rss_spawn_delta_kib", "rss_peak_kib")
FIELDS = (
    "case", "actors", "addressed", "cap_updates", "events", "timer_fires", "effects",
    "samples", *LATENCY, *RSS, *ALLOCATION, "dispatch", "worker_threads", "parallel_ticks",
    "executor",
)


def number(name, value):
    try:
        parsed = float(value)
    except ValueError:
        raise ValueError(f"invalid {name}: {value!r}") from None
    if not math.isfinite(parsed) or parsed < 0:
        raise ValueError(f"invalid {name}: {value!r}")
    return parsed


def read_row(text, measurement, workload, samples):
    lines = list(csv.reader(io.StringIO(text), strict=True))
    if len(lines) != 2:
        raise ValueError("benchmark must print one CSV header and one data row")
    header, values = lines
    if len(set(header)) != len(header) or len(values) != len(header):
        raise ValueError("duplicate CSV column or data row with wrong length")
    row = dict(zip(header, values))
    missing = set(FIELDS) - row.keys()
    if missing:
        raise ValueError(f"missing benchmark columns: {', '.join(sorted(missing))}")
    case, addressed, dispatch = workload
    expected = dict(
        case=case, actors=ACTORS, addressed=addressed, dispatch=dispatch,
        worker_threads=WORKERS, samples=samples, executor="single",
        parallel_ticks=samples if dispatch == "parallel" else 0,
    )
    expected.update(zip(
        ("cap_updates", "events", "timer_fires", "effects"),
        (addressed * count for count in COUNTS[case]),
    ))
    for name, value in expected.items():
        if row[name] != str(value):
            raise ValueError(f"expected {name}={value}, got {row[name]!r}")
    latencies = [number(name, row[name]) for name in LATENCY]
    if latencies != sorted(latencies):
        raise ValueError("expected P50 <= P95 <= P99")
    for name in RSS:
        if row[name] != "NA" and not (row[name].isascii() and row[name].isdecimal()):
            raise ValueError(f"invalid {name}: {row[name]!r}")
    for name in ALLOCATION:
        if measurement == "latency":
            if row[name] != "NA":
                raise ValueError("latency executable must be built without perf-alloc")
        else:
            number(name, row[name])
    if measurement == "allocation":
        # Do not publish latency from the allocator-instrumented executable.
        row.update(dict.fromkeys(LATENCY, "NA"))
    return {name: row[name] for name in FIELDS}


def measure(binary, manifest, measurement, workload, samples):
    case, addressed, dispatch = workload
    command = [
        binary, case, str(ACTORS), str(addressed), str(samples), manifest,
        "--dispatch", dispatch, "--workers", str(WORKERS), "--executor", "single",
    ]
    if dispatch == "parallel":
        command.extend(("--min-actors", str(MIN_ACTORS)))
    result = subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True, timeout=180)
    return read_row(result.stdout, measurement, workload, samples)


def metric_cell(name, candidate, baseline):
    precision = 3 if name in LATENCY else 1
    head = f"{median(candidate):.{precision}f}"
    if not baseline:
        return head
    base = f"{median(baseline):.{precision}f}"
    if name in LATENCY:
        delta = (
            f"{median((new / old - 1) * 100 for old, new in zip(baseline, candidate)):+.1f}%"
            if all(baseline) else "n/a"
        )
    else:
        # Absolute change also works when the baseline has zero allocations.
        delta = f"{median(new - old for old, new in zip(baseline, candidate)):+.1f}"
    return f"{base} → {head} ({delta})"


def summary(results, paired, repetitions, latency_samples, allocation_samples):
    lines = [
        "## Actor Runtime Release benchmarks", "",
        f"{ACTORS:,} Actors in the World; {WORKERS} Bevy compute threads; "
        f"single-threaded outer executor; {repetitions} repetitions.", "",
        "Each cell reports the median of the process runs. "
        "Hosted-runner timings are noisy; there is no timing pass/fail threshold.", "",
    ]
    if paired:
        lines.extend((
            "Base → candidate on the same runner. Changes in parentheses are medians of "
            "within-pair changes (latency %, allocation absolute). Positive is worse.", "",
        ))
    tables = (
        ("latency", latency_samples, LATENCY, ("P50 (ms)", "P95 (ms)", "P99 (ms)")),
        ("allocation", allocation_samples, ALLOCATION, ("Calls / Tick", "Bytes / Tick")),
    )
    for measurement, samples, metrics, columns in tables:
        lines.extend((
            f"### {measurement.title()} ({samples} measured Ticks per run)", "",
            "| Workload | Addressed Actors | Dispatch | " + " | ".join(columns) + " |",
            "|---|---:|---|" + "---:|" * len(metrics),
        ))
        for workload in WORKLOADS:
            case, addressed, dispatch = workload

            def values(name, revision):
                return [
                    float(results[measurement, rep, workload, revision][name])
                    for rep in range(1, repetitions + 1)
                ]

            cells = [metric_cell(
                name, values(name, "candidate"), values(name, "baseline") if paired else [],
            ) for name in metrics]
            lines.append(f"| {case} | {addressed:,} | {dispatch} | " + " | ".join(cells) + " |")
        lines.append("")
    lines.append("Per-run measurements, runner metadata and build revisions are in the artifact.")
    return "\n".join(lines) + "\n"


def environment(args):
    try:
        cpu = next(
            line.split(":", 1)[1].strip()
            for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines()
            if line.partition(":")[0].strip() == "model name"
        )
    except (OSError, StopIteration):
        cpu = platform.processor() or platform.machine()
    return {
        "platform": platform.platform(),
        "cpu_model": cpu,
        "logical_cpus_available": len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity")
        else os.cpu_count(),
        "github": {
            key: os.environ[key]
            for key in ("GITHUB_EVENT_NAME", "GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT", "RUNNER_ARCH",
                        "ImageOS", "ImageVersion")
            if key in os.environ
        },
        "paired": args.baseline_dir is not None,
        "world_actors": ACTORS,
        "workers": WORKERS,
        "parallel_min_actors": MIN_ACTORS,
        "executor": "single",
        "repetitions": args.repetitions,
        "latency_samples": args.latency_samples,
        "allocation_samples": args.allocation_samples,
    }


def run(args):
    variants = [("candidate", args.candidate_dir.resolve(), args.manifest.resolve())]
    if args.baseline_dir is not None:
        variants.insert(0, ("baseline", args.baseline_dir.resolve(), args.baseline_manifest.resolve()))
    for _, directory, manifest in variants:
        for path in (manifest, directory / "latency", directory / "allocation"):
            if not path.is_file():
                raise ValueError(f"required file is missing: {path}")

    output = args.output_dir
    output.mkdir(parents=True, exist_ok=True)
    for name in ("environment.json", "measurements.csv", "summary.md"):
        if (output / name).exists():
            raise ValueError(f"use a fresh output directory; {output / name} already exists")
    (output / "environment.json").write_text(
        json.dumps(environment(args), indent=2) + "\n", encoding="utf-8",
    )
    results = {}
    with (output / "measurements.csv").open("w", encoding="utf-8", newline="") as result_file:
        writer = csv.DictWriter(result_file, ("measurement", "rep", "revision", *FIELDS))
        writer.writeheader()
        for measurement, samples in (("latency", args.latency_samples),
                                     ("allocation", args.allocation_samples)):
            for rep in range(1, args.repetitions + 1):
                for index, workload in enumerate(WORKLOADS):
                    # No overlapping benchmarks; alternate who goes first within each workload.
                    order = variants if (rep + index) % 2 else reversed(variants)
                    for revision, directory, manifest in order:
                        case, addressed, dispatch = workload
                        print(f"{measurement} rep {rep}: {revision} {case} {addressed} {dispatch}",
                              flush=True)
                        row = measure(directory / measurement, manifest, measurement, workload, samples)
                        results[measurement, rep, workload, revision] = row
                        writer.writerow(dict(measurement=measurement, rep=rep, revision=revision, **row))
                        result_file.flush()
    report = summary(results, len(variants) == 2, args.repetitions,
                     args.latency_samples, args.allocation_samples)
    (output / "summary.md").write_text(report, encoding="utf-8")
    if args.summary_file is not None and args.summary_file.resolve() != (output / "summary.md").resolve():
        with args.summary_file.open("a", encoding="utf-8") as fp:
            fp.write(report)


def positive_int(value):
    parsed = int(value)
    if parsed < 1:
        raise argparse.ArgumentTypeError("must be a positive integer")
    return parsed


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate-dir", required=True, type=Path, help="directory with latency and allocation executables")
    parser.add_argument("--manifest", type=Path, default=MANIFEST, help="candidate demo manifest")
    parser.add_argument("--baseline-dir", type=Path, help="optional comparison executables")
    parser.add_argument("--baseline-manifest", type=Path, help="required when comparing a baseline")
    parser.add_argument("--output-dir", required=True, type=Path, help="fresh directory for benchmark reports")
    parser.add_argument("--summary-file", type=Path, help="also append Markdown to this file (e.g. GITHUB_STEP_SUMMARY)")
    parser.add_argument("--repetitions", type=positive_int, default=3)
    parser.add_argument("--latency-samples", type=positive_int, default=300)
    parser.add_argument("--allocation-samples", type=positive_int, default=100)
    args = parser.parse_args(argv)
    if (args.baseline_dir is None) != (args.baseline_manifest is None):
        parser.error("--baseline-dir and --baseline-manifest must be supplied together")
    try:
        run(args)
    except subprocess.CalledProcessError as error:
        print(f"perf_ci: benchmark exited {error.returncode}", file=sys.stderr)
        return error.returncode if error.returncode > 0 else 1
    except (csv.Error, ValueError, OSError, subprocess.TimeoutExpired) as error:
        print(f"perf_ci: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
