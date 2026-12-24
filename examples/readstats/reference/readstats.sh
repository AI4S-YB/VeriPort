#!/bin/bash
# readstats reference implementation: statistics of the reads in a FASTQ file that pass the filters.
# Usage: readstats.sh [--min-len N] [--threads N] <input directory> <output directory>
# Reads <input directory>/reads.fq.gz and writes <output directory>/stats.tsv.
# When VERIPORT_TRACE is set, the per-stage record counts are written to the file it names.
set -euo pipefail
min_len=20
while [[ $# -gt 2 ]]; do
  case "$1" in
    --min-len) min_len=$2; shift 2 ;;
    --threads) shift 2 ;;
    *) echo "未知参数 $1" >&2; exit 2 ;;
  esac
done
in=$1
out=$2
mkdir -p "$out"
gzip -dc "$in/reads.fq.gz" | awk -v min="$min_len" -v out="$out/stats.tsv" -v trace="${VERIPORT_TRACE:-}" '
NR % 4 == 2 {
  n++
  if (length($0) < min) { short++; next }
  if ($0 ~ /[Nn]/) { hasn++; next }
  kept++
  bases += length($0)
  s = toupper($0)
  gc += gsub(/[GC]/, "", s)
}
END {
  printf "reads_in\t%d\nreads_kept\t%d\nbases_kept\t%d\n", n, kept, bases > out
  printf "mean_len\t%.4f\ngc_fraction\t%.6f\n", (kept ? bases / kept : 0), (bases ? gc / bases : 0) > out
  if (trace != "")
    printf "{\"stages\":[{\"name\":\"read\",\"input\":%d,\"output\":%d,\"dropped\":{}},{\"name\":\"filter\",\"input\":%d,\"output\":%d,\"dropped\":{\"too_short\":%d,\"has_n\":%d}}]}\n", n, n, n, kept, short, hasn > trace
}'
