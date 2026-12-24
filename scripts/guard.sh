#!/bin/sh
# Entry point of the guard that runs before a tool call. All the decision logic is in `veriport guard`; this script only handles the case where the command is missing.

if command -v veriport >/dev/null 2>&1; then
    exec veriport guard
fi
# A downloaded release keeps the program next to the plugin, in bin/; use it when veriport is not on PATH.
here=$(cd "$(dirname "$0")/.." && pwd)
for program in "$here/bin/veriport" "$here/bin/veriport.exe"; do
    if [ -x "$program" ]; then
        exec "$program" guard
    fi
done

# veriport is not installed: allow outside a veriport project, refuse inside one;
# otherwise the guard would stop working without anyone noticing.
dir=$PWD
while [ -n "$dir" ] && [ "$dir" != "/" ]; do
    if [ -f "$dir/veriport/guard.json" ]; then
        echo "veriport: the veriport command was not found, so read/write permissions cannot be checked. Run cargo install --path crates/veriport-cli in the veriport source directory first" >&2
        exit 2
    fi
    dir=$(dirname "$dir")
done
exit 0
