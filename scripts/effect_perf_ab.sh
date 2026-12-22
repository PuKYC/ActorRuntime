#!/usr/bin/env sh
# Paired A/B benchmark for examples/effect_perf: alternates two builds on the
# same host and appends a label/rep prefix to each scenario row.
#
# usage: scripts/effect_perf_ab.sh OUT.csv LABEL_A BIN_A LABEL_B BIN_B [ACTORS] [SAMPLES] [REPS]
#   ACTORS   actor count passed to effect_perf, default 10000
#   SAMPLES  measured samples, default 100 (long scenarios still run >= 10000)
#   REPS     repetitions of the whole scenario matrix, default 3
#   CPUS     optional taskset cpu list via CPUS env var, e.g. CPUS=4-6
set -eu

if [ "$#" -lt 5 ]; then
  sed -n '2,10p' "$0" >&2
  exit 2
fi

out=$1
label_a=$2
bin_a=$3
label_b=$4
bin_b=$5
actors=${6:-10000}
samples=${7:-100}
reps=${8:-3}

run_one() {
  rep=$1
  label=$2
  bin=$3
  if [ -n "${CPUS:-}" ]; then
    csv=$(taskset -c "$CPUS" "$bin" "$actors" "$samples")
  else
    csv=$("$bin" "$actors" "$samples")
  fi
  printf '%s\n' "$csv" | LC_ALL=C awk -v rep="$rep" -v label="$label" '
    { sub(/\r$/, "") }
    NR == 1 {
      if ($0 !~ /^scenario,actors,samples,/) {
        print "perf_effect_ab: invalid effect_perf header" > "/dev/stderr"
        exit 1
      }
      next
    }
    NF { print rep "," label "," $0 }
    END {
      if (NR < 2) exit 1
    }
  '
}

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
: >"$tmp"
for rep in $(seq 1 "$reps"); do
  for side in A B; do
    if [ "$side" = A ]; then
      run_one "$rep" "$label_a" "$bin_a" >>"$tmp"
    else
      run_one "$rep" "$label_b" "$bin_b" >>"$tmp"
    fi
  done
done
{
  printf 'rep,label,scenario,actors,samples,p50_us,p95_us,p99_us,allocs_per_tick,alloc_bytes_per_tick,active_effects,modifier_sources,effect_storage_bytes,pending_deadlines,stale_deadlines,lifecycle_us,deadline_us,request_sort_us,validation_us,application_us,removal_us,execution_us,permission_us,compact_us,settlement_us\n'
  cat "$tmp"
} >"$out"
rm -f "$tmp"
trap - EXIT
echo "wrote $out"
