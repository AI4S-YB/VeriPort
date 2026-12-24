#!/bin/sh
# 用指定的模型无头运行 Claude Code，加载 VeriPort 插件。用来让不同的模型各跑一遍同一个任务。
#
#   scripts/run-model.sh <模型> <项目目录> <提示词> [传给 claude 的其他参数…]
#
# 例：scripts/run-model.sh deepseek/deepseek-flash ~/ports/bwa-rs "/veriport:port 用 Rust 重写 bwa"
#
# 模型经一个兼容 Anthropic 接口的本机网关访问（默认是 magpie 的 http://127.0.0.1:3425），
# 只对这一个进程设置环境变量，不改动你自己的 Claude Code 配置和登录。
# 每次运行使用独立的配置目录（VERIPORT_RUN_HOME，默认 <项目目录>/../.veriport-runs/<模型>），
# 所以你平时的设置、插件和 MCP 服务器不会被带进来。
#
# 环境变量：
#   VERIPORT_GATEWAY      网关地址，默认 http://127.0.0.1:3425
#   VERIPORT_GATEWAY_KEY  网关的密钥；magpie 在本机不需要，默认是占位符
#   VERIPORT_SUBAGENT_MODEL  角色 Agent 用的模型，默认与主会话相同
#   VERIPORT_OUTPUT_FORMAT   json（默认，只有最终结果）或 stream-json（逐条记录，文件扩展名 .jsonl）
#   VERIPORT_PERMISSION_MODE 默认 acceptEdits：可以读写文件，运行命令仍需许可（无头模式下即被拒绝）。
#                            完整的移植要运行构建和参考软件，需要由你明确设成 bypassPermissions。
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
# VERIPORT_OUTPUT_FORMAT=stream-json 时逐条记录消息和工具调用，运行中就能看进度，事后也能核对它读写过什么。
if [ "${VERIPORT_OUTPUT_FORMAT:-json}" = "stream-json" ]; then
    out="$home/$stamp.jsonl"
    format="--output-format stream-json --verbose"
else
    out="$home/$stamp.json"
    format="--output-format json"
fi

# hook 要能找到 veriport 命令：优先用已安装的，其次用源码目录里构建出来的。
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
