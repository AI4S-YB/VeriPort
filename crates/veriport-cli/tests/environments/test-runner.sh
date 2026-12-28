#!/bin/sh
# Test fixture for the administrator-supplied runner protocol. Synthetic
# projects only. This deliberately uses the same Linux host and bubblewrap.
set -eu
test "$#" -eq 5
phase=$1 candidate=$2 logs=$3 input=$4 script=$5
cd "$logs"
set -- --unshare-all --new-session --die-with-parent --cap-drop ALL \
    --dev /dev --proc /proc --tmpfs /tmp --dir /tmp/home --dir /run
for path in /usr /bin /sbin /lib /lib64 /etc/ld.so.cache /etc/alternatives; do
    if test -e "$path"; then set -- "$@" --ro-bind "$path" "$path"; fi
done
case "$phase" in
    build)
        test "$input" = -
        set -- "$@" --bind "$candidate" "$candidate"
        fixtures="$candidate/tests/fixtures"
        if test -d "$fixtures"; then
            set -- "$@" --ro-bind "$fixtures" "$fixtures"
        fi
        ;;
    case) set -- "$@" --ro-bind "$candidate" "$candidate" ;;
    reference)
        test "$candidate" = -
        candidate=$logs
        set -- "$@" --ro-bind '@REFERENCES@' /opt/reference
        ;;
    *) exit 2 ;;
esac
if test "$input" != -; then set -- "$@" --ro-bind "$input" "$input"; fi
set -- "$@" --bind "$logs" "$logs" --chdir "$candidate" --setenv HOME /tmp/home
exec '@BWRAP@' "$@" -- timeout --kill-after=2 30 sh -c "$script"
