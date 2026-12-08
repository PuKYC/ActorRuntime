#!/usr/bin/env sh
# Paired A/B benchmark: same workload matrix, alternating between two builds.
#
# usage: scripts/perf_ab.sh OUT.csv LABEL_A BIN_A LABEL_B BIN_B [CPUS] [MANIFEST] [REPS]
#   CPUS       taskset cpu list, default 4-6
#   MANIFEST   actor manifest, default assets/demo/manifest.json
#   REPS       repetitions of the whole matrix, default 3
#   A_ARGS     extra flags for build A, e.g. A_ARGS="--dispatch parallel --min-actors 64 --workers 3"
#   B_ARGS     extra flags for build B, same syntax
# Benchmark stdout: one unquoted CSV header and one data row; allocation blanks/NA are preserved.
# Output columns: rep,label,workload,addressed,p50_ms,p95_ms,p99_ms,alloc_calls,alloc_bytes
# Keep REPS >= 3: this host is noisy, so only medians over repetitions are comparable.
set -eu

if [ "$#" -lt 5 ]; then
  sed -n '2,15p' "$0" >&2
  exit 2
fi

out=$1
label_a=$2
bin_a=$3
label_b=$4
bin_b=$5
cpus=${6:-4-6}
manifest=${7:-assets/demo/manifest.json}
reps=${8:-3}

parse_benchmark_csv() {
  LC_ALL=C awk -F, '
    function invalid(reason) {
      print "perf_ab: " reason > "/dev/stderr"
      failed = 1
      exit 1
    }
    BEGIN {
      count = split("p50_ms,p95_ms,p99_ms,alloc_calls_per_tick,alloc_bytes_per_tick", names, ",")
    }
    { sub(/\r$/, "") }
    /["\r]/ { invalid("malformed benchmark CSV: expected unquoted fields") }
    NR == 1 {
      if (!NF) invalid("missing benchmark CSV header")
      width = NF
      for (i = 1; i <= NF; i++) {
        if ($i == "") invalid("malformed benchmark CSV header: empty column name")
        if ($i in column) invalid("malformed benchmark CSV header: duplicate column " $i)
        column[$i] = i
      }
      for (i = 1; i <= count; i++) {
        if (!(names[i] in column)) invalid("missing benchmark CSV header column " names[i])
      }
      next
    }
    NR > 2 { invalid("malformed benchmark CSV: expected exactly one data row") }
    NF != width { invalid("malformed benchmark CSV: expected " width " fields, got " NF) }
    {
      for (i = 1; i <= count; i++) {
        value = $(column[names[i]])
        if (!(i > 3 && (value == "" || value == "NA")) &&
            value !~ /^([0-9]+([.][0-9]*)?|[.][0-9]+)([eE][+-]?[0-9]+)?$/) {
          invalid("malformed benchmark CSV: invalid value for " names[i])
        }
        row = row (i == 1 ? "" : ",") value
      }
    }
    END {
      if (!failed) {
        if (!NR) invalid("missing benchmark CSV header")
        if (NR != 2) invalid("missing benchmark CSV data row")
        print row
      }
    }
  '
}

printf 'rep,label,workload,addressed,p50_ms,p95_ms,p99_ms,alloc_calls,alloc_bytes\n' >"$out"

for rep in $(seq 1 "$reps"); do
  for workload in move:1000 move:10000 combo:10000 revoke:10000 timers:10000; do
    case_name=${workload%%:*}
    addressed=${workload##*:}
    for side in A B; do
      if [ "$side" = A ]; then
        label=$label_a
        bin=$bin_a
        extra=${A_ARGS:-}
      else
        label=$label_b
        bin=$bin_b
        extra=${B_ARGS:-}
      fi
      # Capture the benchmark status before parsing any of its stdout.
      # shellcheck disable=SC2086 # A_ARGS/B_ARGS are intentional flag lists
      csv=$(taskset -c "$cpus" "$bin" "$case_name" 10000 "$addressed" 300 "$manifest" \
        $extra --executor single) || {
        status=$?
        printf 'perf_ab: %s (%s, rep %s, %s:%s): taskset/benchmark exited %s\n' \
          "$label" "$bin" "$rep" "$case_name" "$addressed" "$status" >&2
        exit "$status"
      }
      metrics=$(printf '%s\n' "$csv" | parse_benchmark_csv) || {
        printf 'perf_ab: invalid CSV from %s (%s, rep %s, %s:%s)\n' \
          "$label" "$bin" "$rep" "$case_name" "$addressed" >&2
        exit 1
      }
      printf '%s,%s,%s,%s,%s\n' "$rep" "$label" "$case_name" "$addressed" "$metrics" >>"$out"
    done
  done
done

echo "wrote $out"
