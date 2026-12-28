#!/bin/sh
# Build a release archive of VeriPort for one target.
#
#   scripts/package.sh <target triple> <output directory> [--smoke]
#
# The archive unpacks to one directory that is both the program and the Claude Code plugin:
#
#   veriport-<version>-<target>/
#     bin/veriport            (and bin/veriport-ui when it has been built for this target)
#     start-web.sh            opens VeriPort in the browser on Unix
#     VeriPort.app            macOS, when the desktop app has been built: open it with a double click
#     .claude-plugin/ agents/ skills/ hooks/ scripts/     the plugin
#     pi/                                                 the same guard and role agents for pi
#     examples/ docs/ README.md README.zh-CN.md LICENSE
#
# veriport looks for the plugin in the directories above its own executable, so nothing has to be configured
# after unpacking: put bin/ on PATH (or link bin/veriport into a directory that already is).
#
# --smoke unpacks the archive somewhere else and runs the program from there. Use it only when this machine can
# run the target.
set -eu

if [ $# -lt 2 ]; then
    sed -n '2,4p' "$0" >&2
    exit 2
fi
target=$1
out=$2
smoke=${3:-}

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
mkdir -p "$out"
out=$(cd "$out" && pwd)

version=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -1)
name="veriport-$version-$target"
case $target in
    *windows*) exe=.exe ;;
    *) exe= ;;
esac

cargo build --release --locked --target "$target" -p veriport-cli
release="${CARGO_TARGET_DIR:-target}/$target/release"

# A Windows release must contain the matching UI and CLI.
case $target in
    *windows*) test -f "$release/veriport-ui.exe" || { echo "Build veriport-ui first" >&2; exit 1; } ;;
esac

stage="$out/$name"
if [ -e "$stage" ]; then
    echo "package.sh: $stage already exists; remove it or choose another output directory" >&2
    exit 1
fi
mkdir -p "$stage/bin" "$stage/docs"
cp "$release/veriport$exe" "$stage/bin/"
if [ -f "$release/veriport-ui$exe" ]; then
    cp "$release/veriport-ui$exe" "$stage/bin/"
    case $target in
        *apple-darwin) scripts/macos-app.sh "$release" "$stage" ;;
    esac
fi
cp -R .claude-plugin agents skills hooks scripts pi examples "$stage/"
# A Windows checkout shared with Linux may still have CRLF scripts, even with eol=lf.
# Normalize the archive copies only. The kernel reads the shebang before invoking sh.
cr=$(printf '\r')
for script in "$stage"/scripts/*.sh "$stage"/examples/readstats/*.sh "$stage"/examples/readstats/reference/*.sh; do
    test -f "$script" && test ! -L "$script" || exit 1
    sed "s/${cr}\$//" "$script" > "$script.lf"
    chmod 755 "$script.lf"
    mv "$script.lf" "$script"
done
mv "$stage/scripts/start-web.sh" "$stage/"
case $target in
    *windows*) rm "$stage/start-web.sh" ;;
esac
cp LICENSE README.md README.zh-CN.md "$stage/"
cp docs/getting-started.md docs/getting-started.zh-CN.md docs/setup-prompt.md docs/pi.md docs/pi.zh-CN.md "$stage/docs/"
cp docs/execution-*.md docs/guide.zh-CN.md "$stage/docs/"

case $target in
    *windows*)
        archive="$name.zip"
        (cd "$out" && 7z a -tzip -bso0 -bsp0 "$archive" "$name")
        ;;
    *)
        archive="$name.tar.gz"
        tar -C "$out" -czf "$out/$archive" "$name"
        ;;
esac
if command -v sha256sum >/dev/null 2>&1; then
    (cd "$out" && sha256sum "$archive" > "$archive.sha256")
else
    (cd "$out" && shasum -a 256 "$archive" > "$archive.sha256")
fi

if [ "$smoke" = "--smoke" ]; then
    # Run from a fresh copy of the archive, with no plugin directory configured, as a user would after downloading.
    check=$(mktemp -d)
    case $target in
        *windows*) (cd "$check" && 7z x -bso0 -bsp0 "$out/$archive") ;;
        *) tar -C "$check" -xzf "$out/$archive" ;;
    esac
    program="$check/$name/bin/veriport$exe"
    PATH="$check/$name/bin:$PATH"
    export PATH
    unset VERIPORT_PLUGIN_DIR
    if [ "$exe" = ".exe" ]; then test -s "$check/$name/bin/veriport-ui.exe"; fi
    "$program" --version
    "$program" env --help >/dev/null
    "$program" hosted --help >/dev/null
    "$program" audit --help >/dev/null
    test -s "$check/$name/docs/execution-acceptance.zh-CN.md"
    # The desktop app carries its own copy of the plugin, pi's extension included.
    if [ -d "$check/$name/VeriPort.app" ]; then test -f "$check/$name/VeriPort.app/Contents/Resources/pi/veriport.ts"; fi
    # doctor exits with an error when Claude Code is missing, which is the case on a build machine; only the plugin line matters here.
    report=$("$program" doctor 2>&1 || true)
    printf '%s\n' "$report" | sed -n '1,3p'
    if ! printf '%s\n' "$report" | grep -q "✓ plugin dir"; then
        echo "package.sh: the unpacked program did not find the plugin next to it" >&2
        exit 1
    fi
    "$program" -C "$check/smoke-rs" init --request "smoke test" >/dev/null
    test -f "$check/smoke-rs/veriport/contract.yaml"
    case $target in
        *windows*) ;;
        *)
            # The page starts and serves itself, but answers nothing else without the link.
            HOME="$check" "$check/$name/start-web.sh" --no-open --port 38999 >"$check/web.log" 2>&1 </dev/null &
            page=$!
            sleep 2
            probe() {
                curl --noproxy '*' --max-time 5 -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:38999/$1" || true
            }
            served=$(probe "")
            closed=$(probe api/state)
            if ! kill "$page" 2>/dev/null || [ "$served $closed" != "200 403" ]; then
                echo "package.sh: the web page did not start as expected ($served $closed)" >&2
                # The web log can include a live login URL.
                echo "Local log: $check/web.log" >&2
                exit 1
            fi
            ;;
    esac
    echo "smoke test passed: $archive"
fi

# The staging directory is only needed to make the archive.
rm -r "$stage"
ls -l "$out/$archive" "$out/$archive.sha256"
