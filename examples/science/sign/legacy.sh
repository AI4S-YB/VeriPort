#!/bin/sh
# Intentional historical defect. The specification is treated minus control.
set -eu
awk '{ print $1, $2 - $3 }' "$1/counts.txt" > "$2/delta.txt"
