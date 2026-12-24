#!/bin/bash
# readstats 参考实现：统计 FASTQ 里通过过滤的 reads。
# 用法：readstats.sh [--min-len N] [--threads N] <输入目录> <输出目录>
# 读取 <输入目录>/reads.fq.gz，写出 <输出目录>/stats.tsv。
# 设置了 VERIPORT_TRACE 时，把各阶段的记录数写到它指向的文件。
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
