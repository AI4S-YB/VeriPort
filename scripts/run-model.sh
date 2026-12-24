#!/bin/sh
# Run Claude Code headlessly with a given model and the VeriPort plugin loaded. Lets several models each do the same task.
#
#   scripts/run-model.sh <model> <project directory> <prompt> [other arguments passed to claude...]
#
# Example: scripts/run-model.sh deepseek/deepseek-flash ~/ports/fastx-rs "/veriport:port rewrite fastx_trimmer in Rust"
#
# The model is reached through a local gateway that speaks the Anthropic API (by default magpie at http://127.0.0.1:3425).
# The environment variables are set for this one process only; your own Claude Code configuration and login are not touched.
# Each run uses its own configuration directory (VERIPORT_RUN_HOME, by default <project directory>/../.veriport-runs/<model>),
# so your usual settings, plugins and MCP servers are not brought in.
#
# Environment variables:
#   VERIPORT_GATEWAY      gateway address, default http://127.0.0.1:3425
#   VERIPORT_GATEWAY_KEY  the gateway's key; magpie does not need one locally, the default is a placeholder
#   VERIPORT_SUBAGENT_MODEL  model used by the role agents, default the same as the main session
#   VERIPORT_OUTPUT_FORMAT   json (default, only the final result) or stream-json (one record per line, file extension .jsonl)
#   VERIPORT_PERMISSION_MODE default acceptEdits: files can be read and written, running commands still needs permission (which in headless mode means refused).
#                            A full port has to run builds and the reference software; for that you must explicitly set it to bypassPermissions.
set -eu

if [ $# -lt 3 ]; then
    sed -n '2,5p' "$0" >&2
    exit 2
fi
model=$1
project=$2
prompt=$3
shift 3

root=$(cd "$(dirname "$0")/.." && pwd)
project=$(cd "$project" && pwd)
slug=$(printf '%s' "$model" | tr -c 'A-Za-z0-9._-' '_')
home=${VERIPORT_RUN_HOME:-$(dirname "$project")/.veriport-runs/$slug}
mkdir -p "$home/config"
stamp=$(date +%Y%m%d-%H%M%S)
# With VERIPORT_OUTPUT_FORMAT=stream-json every message and tool call is recorded as it happens, so progress is visible during the run and what it read and wrote can be checked afterwards.
if [ "${VERIPORT_OUTPUT_FORMAT:-json}" = "stream-json" ]; then
    out="$home/$stamp.jsonl"
    format="--output-format stream-json --verbose"
else
    out="$home/$stamp.json"
    format="--output-format json"
fi

# The hook has to find the veriport command: prefer the installed one, otherwise the one built in the source directory.
if ! command -v veriport >/dev/null 2>&1; then
    for dir in "$root/target/release" "$root/target/debug"; do
        if [ -x "$dir/veriport" ]; then
            PATH="$dir:$PATH"
            break
        fi
    done
fi

cd "$project"
env PATH="$PATH" \
    CLAUDE_CONFIG_DIR="$home/config" \
    ANTHROPIC_BASE_URL="${VERIPORT_GATEWAY:-http://127.0.0.1:3425}" \
    ANTHROPIC_AUTH_TOKEN="${VERIPORT_GATEWAY_KEY:-local-gateway}" \
    ANTHROPIC_MODEL="$model" \
    ANTHROPIC_DEFAULT_HAIKU_MODEL="$model" \
    ANTHROPIC_SMALL_FAST_MODEL="$model" \
    CLAUDE_CODE_SUBAGENT_MODEL="${VERIPORT_SUBAGENT_MODEL:-$model}" \
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
    claude -p "$prompt" --model "$model" --plugin-dir "$root" \
        --permission-mode "${VERIPORT_PERMISSION_MODE:-acceptEdits}" \
        $format "$@" < /dev/null > "$out" 2> "$home/$stamp.err" || status=$?
echo "$out"
exit "${status:-0}"
