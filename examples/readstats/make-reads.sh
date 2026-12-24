#!/bin/bash
# Generate deterministic simulated reads: make-reads.sh <seed> <count> <lowercase fraction> <output directory>
# About 5% of the reads are shorter than 20 bp and about 3% contain an N; the "lowercase fraction" of the reads is written in lowercase (soft-masked).
set -euo pipefail
mkdir -p "$4"
awk -v seed="$1" -v n="$2" -v lower="$3" 'BEGIN {
  srand(seed); split("A C G T", base, " ")
  quality = sprintf("%130s", ""); gsub(/ /, "I", quality)
  for (i = 1; i <= n; i++) {
    len = 30 + int(rand() * 90)
    if (rand() < 0.05) len = 5 + int(rand() * 14)
    seq = ""
    for (j = 0; j < len; j++) seq = seq base[1 + int(rand() * 4)]
    if (rand() < 0.03) seq = substr(seq, 1, int(len / 2)) "N" substr(seq, int(len / 2) + 2)
    if (rand() < lower) seq = tolower(seq)
    printf "@read%d\n%s\n+\n%s\n", i, seq, substr(quality, 1, len)
  }
}' | gzip -c > "$4/reads.fq.gz"
