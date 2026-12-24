#!/bin/bash
# 端到端演示：把 reference/readstats.sh 重写成 Rust，全程由 VeriPort 的评估器把关。
#
# 用法：demo.sh <一个新的工作目录>
#
# 工作目录里会出现三样东西：
#   project/        开发机上的项目（Agent 工作的地方）
#   evaluator/      独立评估环境（这里用本机的另一个目录代替另一台服务器）
#   evaluator.key   评估方的签名密钥
#
# candidate/ 里的初版 Rust 实现故意带着两个错误：
#   1. 只读第一个 gzip 压缩块 —— 开发数据是单块压缩，差分测试看不出来，由变形测试发现；
#   2. 不认小写碱基 —— 开发数据全是大写，只有留出数据里有，由独立评估发现。
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
veriport() { "${VERIPORT:-veriport}" "$@"; }
[[ $# -eq 1 ]] || { echo "用法：demo.sh <一个新的工作目录>" >&2; exit 2; }
[[ ! -e $1/project ]] || { echo "$1/project 已存在，请换一个目录" >&2; exit 2; }
mkdir -p "$1"
work=$(cd "$1" && pwd)
P=$work/project
E=$work/evaluator
export VERIPORT_EVALUATOR_KEY=$work/evaluator.key

step() { printf '\n══════ %s\n' "$*"; }
# 有检查未通过时 veriport 以状态码 1 退出，演示需要继续往下走。
try() { "$@" || true; }

# 演示里没有真的 Agent。下面三个函数把 Claude Code 会发给 hook 的同样的 JSON 喂给 `veriport guard`，
# 这样读写防护和事件日志走的是和真实会话相同的路径。
hook() { # hook <角色，空表示监督者> <事件> <工具> <工具参数 JSON>
  local agent=null
  [[ -z $1 ]] || agent="\"veriport:$1\""
  printf '{"cwd":"%s","hook_event_name":"%s","tool_name":"%s","tool_input":%s,"agent_type":%s}' \
    "$P" "$2" "$3" "$4" "$agent" | veriport guard
}
# as <角色> <veriport 的参数…>：以某个角色的身份运行一条 veriport 命令。
as() {
  local role=$1; shift
  hook "$role" PreToolUse Bash "{\"command\":\"veriport $*\"}" && veriport -C "$P" "$@"
}
# delegate <角色> <说明>：监督者把工作交给角色 Agent；returned 是它返回。
delegate() { hook "" PreToolUse Agent "{\"subagent_type\":\"veriport:$1\",\"description\":\"$2\"}"; }
returned() { hook "" PostToolUse Agent "{\"subagent_type\":\"veriport:$1\",\"description\":\"$2\"}"; }
# attempt <角色> <工具> <文件>：某个角色试图读写一个文件，被拦下时打印原因。
attempt() { hook "$1" PreToolUse "$2" "{\"file_path\":\"$3\"}" || true; }

step "1  评估方：生成签名密钥"
public=$(veriport keygen | sed -n 's/^公钥：//p')
echo "公钥 $public"

step "2  开发机：建立项目，填写契约，采集参考结果，编写验证清单"
veriport -C "$P" init --request "用 Rust 重写 readstats.sh"
perl -pi -e 's/^  name: ""/  name: "readstats.sh"/; s/^  version: ""/  version: "1.0"/' "$P/veriport/contract.yaml"
# 两边的峰值内存都只有 2 MB 左右，差的是进程启动的固定开销，所以把内存上限放宽到 2 倍。
perl -pi -e 's/^  memory_ratio: 1\.0 /  memory_ratio: 2.0 /' "$P/veriport/contract.yaml"
# 第一道关口：值不值得重写。画像 Agent 记下事实，结论由工具推出；没有评估过的项目批准不了契约。
echo "监督者自己记评估（应当被拦下）："
try as "" worth set --maintenance abandoned --maintenance-evidence x --efficiency low --efficiency-evidence x
as profiler worth set --maintenance stale --maintenance-evidence "示例脚本，没有版本管理和测试" \
  --efficiency low --efficiency-evidence "单线程 gzip 加 awk，40 万条 reads 要 1.3 秒"
# 要求交叉检验：报告里必须有一次针对当前代码的结果。
perl -pi -e 's/^  require_crosscheck: false/  require_crosscheck: true/' "$P/veriport/contract.yaml"
perl -pi -e 's/title: ""/title: "统计结果与参考脚本一致"/; s/oracle: ""/oracle: "最终输出和各阶段记录数"/; s/acceptance: ""/acceptance: "tests\/acceptance\/cases\/m1.yaml"/' "$P/veriport/milestones.yaml"
printf 'public_keys: ["%s"]\nssh: ""\nremote: "%s"\n' "$public" "$E" > "$P/veriport/evaluator.yaml"

cp "$here/reference/readstats.sh" "$P/references/"
delegate validator "M1：采集参考结果，编写验证清单"
"$here/make-reads.sh" 11 40000 0 "$P/tests/fixtures/dev-small"
as validator capture --input tests/fixtures/dev-small --out tests/oracle/dev-small -- \
  bash references/readstats.sh {input} {out}

mkdir -p "$P/tests/acceptance/cases"
cp "$here/checks/candidate.yaml" "$P/tests/acceptance/"
cp "$here/checks/m1.yaml" "$here/checks/holdout.yaml" "$P/tests/acceptance/cases/"
mkdir -p "$P/tests/acceptance/probes"
cp "$here/checks/probes.yaml" "$P/tests/acceptance/probes/m1.yaml"
veriport -C "$P" approve --by demo
echo "封存之前试跑探测：只运行参考命令"
as validator crosscheck --dry-run
as validator seal
returned validator "M1：采集参考结果，编写验证清单"
as "" milestone M1 in_progress

step "3  实现 Agent 交出初版，本地评估"
as "" tick
delegate implementer "M1：实现 readstats"
cp -R "$here/candidate/." "$P/"
echo "实现 Agent 试图改验证清单、读留出数据："
attempt implementer Edit tests/acceptance/cases/m1.yaml
attempt implementer Read holdout/h1/input/reads.fq.gz
try as implementer eval

step "4  修掉第一个错误（改用能读多个压缩块的解压器），本地评估"
perl -pi -e 's/GzDecoder/MultiGzDecoder/g' "$P/src/main.rs"
try as implementer eval
returned implementer "M1：实现 readstats"
try as "" report

step "4b 交叉检验：清单之外的输入。没有对照实现，实现直接与参考脚本比"
try as "" crosscheck
echo
echo "自动建立的发现记录（带缩减后的复现输入）："
xc=$(grep -l '^source: "crosscheck:' "$P"/validation/findings/F*.md | head -1)
sed -n '/^## Symptom/,/^## Expected/p' "$xc" | sed '$d'
repro=$(sed -n 's/^repro: "\(.*\)"/\1/p' "$xc")
echo "缩减后的输入（$repro/input/reads.fq.gz）："
gzip -dc "$P/$repro/input/reads.fq.gz"

step "4c 性能证据：声明一条基准，测实现、参考脚本、各阶段用时和硬件计数器"
delegate perf "M1：性能证据"
"$here/make-reads.sh" 31 400000 0 "$P/benchmarks/data/reads-400k"
mkdir -p "$P/benchmarks/benches"
cp "$here/checks/bench.yaml" "$P/benchmarks/benches/whole.yaml"
try as perf bench
returned perf "M1：性能证据"

step "5  评估方：研究者放入留出数据，用参考软件采集留出数据的参考结果"
"$here/make-reads.sh" 23 30000 0.2 "$E/holdout/h1/input"
veriport -C "$E" capture --input holdout/h1/input --out holdout/h1/oracle -- \
  bash "$here/reference/readstats.sh" {input} {out}

step "6  提交独立评估"
try as "" submit
echo
echo "自动建立的发现记录（留出数据上的失败不带具体差异）："
sed -n '/^## Symptom/,/^## Expected/p' "$(ls "$P"/validation/findings/F*.md | tail -1)" | sed '$d'

step "7  修掉第二个错误（碱基不分大小写），再次提交"
as "" tick
delegate implementer "修复交叉检验和留出数据发现的问题"
echo "实现 Agent 试图自己写一份评估证明："
attempt implementer Write validation/attestations/fake-signed.json
perl -pi -e "s/seq\.contains\(&b'N'\)/seq.iter().any(|base| base.eq_ignore_ascii_case(&b'N'))/; s/matches!\(base, b'G' \| b'C'\)/matches!(base, b'G' | b'C' | b'g' | b'c')/" "$P/src/main.rs"
try as implementer eval
returned implementer "修复交叉检验和留出数据发现的问题"
try as "" submit
try as "" crosscheck

step "7b 一致之后：重测基准，记下参考软件自身的问题，写下建议"
delegate perf "性能证据和建议"
try as perf bench
echo "记下参考软件自身的问题（照原样复现，不改）："
as triager issue new --kind assumption --affects-results unknown \
  --title "只把 N 和 n 当作未知碱基，其余 IUPAC 简并碱基按普通碱基处理" \
  --evidence "references/readstats.sh 第 22 行的正则是 /[Nn]/" \
  --impact "含 R、Y 等简并碱基的 reads 会通过过滤，并计入 GC 比例的分母；常规测序数据里很少见，组装或合并后的序列里常见" \
  --related "A0002"
as triager issue new --kind bug --affects-results yes \
  --title "输入为空时平均长度和 GC 比例输出 0，而不是报错或标记缺失" \
  --evidence "references/readstats.sh 第 30 行：分母为 0 时输出 0" \
  --impact "空文件或全部被过滤的样本会得到 gc_fraction 0.000000，与真实的 0% GC 无法区分"
as perf advice new --kind performance --changes-results no \
  --title "解压放到单独的线程，与过滤并行" \
  --basis "基准 whole-400k 的各阶段用时：read 阶段占大头" \
  --gain "read 与 filter 重叠执行，预计总用时下降，幅度要测" \
  --cost "引入线程和有界队列；统计量与顺序无关，结果不变"
as perf advice new --kind correctness --changes-results yes \
  --title "含 N 的判断扩展到全部 IUPAC 简并碱基" \
  --basis "R0001：参考脚本只过滤 N 和 n；R、Y 等简并碱基被当作普通碱基计入 GC 比例的分母" \
  --gain "含简并碱基的 reads 不再影响 GC 比例" \
  --cost "reads_kept 和 gc_fraction 会与参考脚本不同，需要研究者决定是否偏离"
returned perf "性能证据和建议"

step "8  分类 Agent 核实后关闭发现，里程碑标记通过，出报告"
delegate triager "核实并关闭全部发现"
perl -pi -e 's/^class: untriaged/class: bug/; s/^status: open/status: fixed/' "$P"/validation/findings/F*.md
returned triager "核实并关闭全部发现"
as "" milestone M1 passed
try as "" report --gate

step "8b 下一步由人决定：Agent 不能替研究者做决定，研究者在终端里做"
echo "— 分类 Agent 试图自己决定改正参考软件的问题："
try as triager decide R0001 --decision fix --by "Xu"
echo "— 研究者本人在终端里决定（不经过 Agent）："
veriport -C "$P" decide R0002 --decision upstream --by "研究者" --note "保持一致，向上游报告"
veriport -C "$P" decide A0002 --decision decline --by "研究者" --note "先不偏离参考软件"
try veriport -C "$P" issue list
try veriport -C "$P" report | tail -2

step "9  外部监督的三道防线"
echo "— 评估之后再改代码，结果立即作废："
echo "// 评估之后的改动" >> "$P/src/main.rs"
try veriport -C "$P" report | sed -n '2,$p'
perl -ni -e 'print unless /评估之后的改动/' "$P/src/main.rs"

echo
echo "— 改动签过名的评估证明："
signed=$(ls "$P"/validation/attestations/*-signed.json | tail -1)
perl -pe 's/\\"cases_run\\":2/\\"cases_run\\":9/' "$signed" > "$P/validation/attestations/forged.json"
try veriport -C "$P" report | sed -n '2,$p'
rm "$P/validation/attestations/forged.json"

echo
echo "— 改动已封存的参考结果后提交："
cp "$P/tests/oracle/dev-small/stats.tsv" "$work/stats.backup"
echo "reads_in	1" > "$P/tests/oracle/dev-small/stats.tsv"
try veriport -C "$P" submit
cp "$work/stats.backup" "$P/tests/oracle/dev-small/stats.tsv"

step "关口  另一个项目：参考软件在持续维护、性能已经很高"
G=$work/gate
veriport -C "$G" init --request "用 Rust 重写 fasttool"
try veriport -C "$G" worth set --maintenance active --maintenance-evidence "上个月有发布，issue 一周内有人回应" \
  --efficiency high --efficiency-evidence "C 加 SIMD，多线程，公开基准里已是同类最快"
echo "批准契约（应当被拒绝）："
try veriport -C "$G" approve --by demo
try veriport -C "$G" report
echo "Agent 替研究者决定继续（应当被拦下）："
printf '{"cwd":"%s","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"veriport decide W --decision proceed --by Xu"},"agent_type":null}' "$G" | veriport guard || true
echo "研究者本人决定继续："
veriport -C "$G" decide W --decision proceed --by "研究者" --note "要在没有 AVX 的机器上用"
veriport -C "$G" worth

step "完成"
try veriport -C "$P" status
echo
echo "时间线（veriport log，或 veriport-ui $P --timeline）："
veriport -C "$P" log --limit 12
echo
echo "报告：$P/validation/REPORT.md"
