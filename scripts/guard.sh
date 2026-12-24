#!/bin/sh
# 工具调用前的防护入口。判断逻辑全部在 `veriport guard` 里，这里只处理命令缺失的情况。

if command -v veriport >/dev/null 2>&1; then
    exec veriport guard
fi

# 没有安装 veriport：不在 veriport 项目里就放行，在项目里则拒绝，
# 否则防护会在没人察觉的情况下失效。
dir=$PWD
while [ -n "$dir" ] && [ "$dir" != "/" ]; do
    if [ -f "$dir/veriport/guard.json" ]; then
        echo "veriport：未找到 veriport 命令，无法校验读写权限。请先在 veriport 源码目录运行 cargo install --path crates/veriport-cli" >&2
        exit 2
    fi
    dir=$(dirname "$dir")
done
exit 0
