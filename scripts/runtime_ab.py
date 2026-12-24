"""Pair two release example directories on Linux; keep raw stdout and normalized CSV."""

import argparse
import csv
import re
import subprocess
from collections import defaultdict
from pathlib import Path
from statistics import median


def workloads(samples):
    for mode in ("serial", "parallel"):
        for case, addressed in (("idle", 0), ("move", 1000), ("move", 10000),
                                ("combo", 10000), ("revoke", 10000), ("timers", 10000)):
            yield f"{mode}-{case}-{addressed}", "perf", [
                case, 10000, addressed, samples, "--executor", "single",
                "--dispatch", mode, "--workers", 3,
            ]
    for n in (1000, 10000):
        yield f"data-{n}", "data_perf", [n]
        yield f"gameplay-{n}", "gameplay_perf", [n, samples]
        yield f"effects-{n}", "effect_perf", [n, samples]


def parse(tool, text):
    if tool == "data_perf":
        for name, value in re.findall(r"(\w+)_ms=([\d.]+)", text):
            yield name, float(value) * 1000, "", "", "", ""
    elif tool == "gameplay_perf":
        for match in re.finditer(
            r"^(\w+)\s+p50=\s*(\d+)ns p95=\s*(\d+)ns p99=\s*(\d+)ns "
            r"max=\s*\d+ns game_alloc/tick=\s*([\d.]+)calls/\s*([\d.]+)B",
            text, re.M,
        ):
            name, *times, calls, size = match.groups()
            yield name, *(int(v) / 1000 for v in times), calls, size
    else:
        for row in csv.DictReader(text.splitlines()):
            if tool == "perf":
                if row["dispatch"] == "parallel" and int(row["addressed"]):
                    if int(row["parallel_ticks"]) != int(row["samples"]):
                        raise ValueError(f"parallel tasks not submitted: {row}")
                yield row["case"], *(float(row[key + "_ms"]) * 1000
                                     for key in ("p50", "p95", "p99")), "", ""
            else:
                yield (row["scenario"], row["p50_us"], row["p95_us"], row["p99_us"],
                       row["allocs_per_tick"], row["alloc_bytes_per_tick"])


def summarize(out):
    groups = defaultdict(lambda: defaultdict(list))
    with (out / "ticks.csv").open() as source:
        for row in csv.DictReader(source):
            groups[row["suite"], row["case"]][row["version"]].append(row)
    with (out / "summary.csv").open("w", newline="") as stream:
        writer = csv.writer(stream, lineterminator="\n")
        metrics = ["median_or_batch_us", "p95_us", "p99_us", "calls", "bytes"]
        writer.writerow(["suite", "case", "paired_delta_pct", "slower_pairs"] +
                        [f"{key}_{side}" for key in metrics for side in ("before", "after")])
        for (suite, case), versions in groups.items():
            pairs = list(zip(versions["before"], versions["after"], strict=True))
            ratios = [float(b[metrics[0]]) / float(a[metrics[0]])
                      for a, b in pairs if float(a[metrics[0]])]
            delta = round(100 * (median(ratios) - 1), 2) if ratios else ""
            values = []
            for key in metrics:
                for version in ("before", "after"):
                    samples = [float(row[key]) for row in versions[version] if row[key]]
                    values.append(round(median(samples), 3) if samples else "")
            writer.writerow([suite, case, delta, sum(r > 1 for r in ratios), *values])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "out"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--cpus", default="4-6")
    parser.add_argument("--samples", type=int, default=100)
    parser.add_argument("--reps", type=int, default=3)
    parser.add_argument("--resume", action="store_true",
                        help="reuse completed stdout files; use identical builds and parameters")
    args = parser.parse_args()
    if args.reps < 1 or args.samples < 1:
        parser.error("reps and samples must be positive")
    args.out.mkdir(parents=True, exist_ok=args.resume)
    builds = [("before", args.before), ("after", args.after)]
    with (args.out / "ticks.csv").open("w", newline="") as stream:
        writer = csv.writer(stream, lineterminator="\n")
        writer.writerow(["rep", "version", "suite", "case", "median_or_batch_us",
                         "p95_us", "p99_us", "calls", "bytes"])
        for rep in range(1, args.reps + 1):
            for name, tool, params in workloads(args.samples):
                for label, root in builds:
                    command = ["taskset", "-c", args.cpus, root / tool, *map(str, params)]
                    path = args.out / f"{rep}-{label}-{name}.txt"
                    text = path.read_text() if path.exists() else subprocess.check_output(command, text=True)
                    rows = list(parse(tool, text))
                    if len(rows) != {"perf": 1, "data_perf": 6, "gameplay_perf": 14,
                                    "effect_perf": 18}[tool]:
                        raise ValueError(f"unexpected {tool} output: {len(rows)} rows")
                    if not path.exists():
                        tmp = path.with_suffix(".tmp")
                        tmp.write_text(text)
                        tmp.replace(path)
                    for row in rows:
                        writer.writerow([rep, label, name, *row])
                    stream.flush()
            builds.reverse()
    summarize(args.out)


if __name__ == "__main__":
    main()
