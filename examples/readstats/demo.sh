#!/bin/bash
# End-to-end demo: rewrite reference/readstats.sh in Rust, with VeriPort's evaluator as the gatekeeper throughout.
#
# Usage: demo.sh <a new working directory>
#
# Three things appear in the working directory:
#   project/        the project on the development machine (where the agents work)
#   evaluator/      the independent evaluation environment (another directory on this machine stands in for another server)
#   evaluator.key   the evaluator's signing key
#
# The first Rust version in candidate/ carries two deliberate bugs:
#   1. it reads only the first gzip member -- the development data is a single member, so differential tests cannot see it; metamorphic tests find it;
#   2. it does not recognize lowercase bases -- the development data is all uppercase, only the holdout data has them; the independent evaluation finds it.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
# `command` skips this function itself: without it, an unset VERIPORT makes the function call itself forever.
veriport() { command "${VERIPORT:-veriport}" "$@"; }
[[ $# -eq 1 ]] || { echo "Usage: demo.sh <a new working directory>" >&2; exit 2; }
[[ ! -e $1/project ]] || { echo "$1/project already exists; choose another directory" >&2; exit 2; }
mkdir -p "$1"
work=$(cd "$1" && pwd)
P=$work/project
E=$work/evaluator
export VERIPORT_EVALUATOR_KEY=$work/evaluator.key
export VERIPORT_REFERENCE_DIR=$here/reference

step() { printf '\n══════ %s\n' "$*"; }
# veriport exits with status 1 when a check fails; the demo has to keep going.
try() { "$@" || true; }

# There is no real agent in the demo. The three functions below feed `veriport guard` the same JSON that Claude Code
# sends to a hook, so the read/write guard and the event log take the same path as in a real session.
hook() { # hook <role, empty for the supervisor> <event> <tool> <tool input JSON>
  local agent=null
  [[ -z $1 ]] || agent="\"veriport:$1\""
  printf '{"cwd":"%s","hook_event_name":"%s","tool_name":"%s","tool_input":%s,"agent_type":%s}' \
    "$P" "$2" "$3" "$4" "$agent" | veriport guard
}
# as <role> <veriport arguments...>: run a veriport command as a given role.
as() {
  local role=$1; shift
  hook "$role" PreToolUse Bash "{\"command\":\"veriport $*\"}" && veriport -C "$P" "$@"
}
# delegate <role> <description>: the supervisor hands work to a role agent; returned is the agent coming back.
delegate() { hook "" PreToolUse Agent "{\"subagent_type\":\"veriport:$1\",\"description\":\"$2\"}"; }
returned() { hook "" PostToolUse Agent "{\"subagent_type\":\"veriport:$1\",\"description\":\"$2\"}"; }
# attempt <role> <tool> <file>: a role tries to read or write a file; when it is blocked, the reason is printed.
attempt() { hook "$1" PreToolUse "$2" "{\"file_path\":\"$3\"}" || true; }

step "1  Evaluator: generate the signing key"
public=$(veriport keygen | sed -n -e 's/^Public key: //p' -e 's/^公钥：//p')
echo "Public key $public"

step "2  Development machine: create the project, fill in the contract, capture reference results, write the acceptance list"
veriport -C "$P" init --request "rewrite readstats.sh in Rust"
perl -pi -e 's/^  name: ""/  name: "readstats.sh"/; s/^  version: ""/  version: "1.0"/' "$P/veriport/contract.yaml"
# Peak memory is only about 2 MB on both sides; the difference is the fixed cost of process startup, so the memory limit is relaxed to 2x.
perl -pi -e 's/^  memory_ratio: 1\.0 /  memory_ratio: 2.0 /' "$P/veriport/contract.yaml"
# The first gate: is the rewrite worth doing. The profiler records the facts and the tool derives the conclusion; a project that has not been assessed cannot have its contract approved.
echo "The supervisor records the assessment itself (should be blocked):"
try as "" worth set --maintenance abandoned --maintenance-evidence x --efficiency low --efficiency-evidence x
as profiler worth set --maintenance stale --maintenance-evidence "example script, no version control and no tests" \
  --efficiency low --efficiency-evidence "single-threaded gzip plus awk, 1.3 s for 400,000 reads"
# Require a cross-check: the report must contain a result for the current code.
perl -pi -e 's/^  require_crosscheck: false/  require_crosscheck: true/' "$P/veriport/contract.yaml"
perl -pi -e 's/title: ""/title: "statistics agree with the reference script"/; s/oracle: ""/oracle: "final output and per-stage record counts"/; s/acceptance: ""/acceptance: "tests\/acceptance\/cases\/m1.yaml"/' "$P/veriport/milestones.yaml"
printf 'public_keys: ["%s"]\nssh: ""\nremote: "%s"\n' "$public" "$E" > "$P/veriport/evaluator.yaml"

cp "$here/reference/readstats.sh" "$P/references/"
delegate validator "M1: capture reference results, write the acceptance list"
"$here/make-reads.sh" 11 40000 0 "$P/tests/fixtures/dev-small"
as validator capture --replayable --input tests/fixtures/dev-small --out tests/oracle/dev-small -- \
  readstats.sh {input} {out}

mkdir -p "$P/tests/acceptance/cases"
cp "$here/checks/candidate.yaml" "$P/tests/acceptance/"
cp "$here/checks/m1.yaml" "$here/checks/holdout.yaml" "$P/tests/acceptance/cases/"
mkdir -p "$P/tests/acceptance/probes"
cp "$here/checks/probes.yaml" "$P/tests/acceptance/probes/m1.yaml"
veriport -C "$P" approve --by demo
echo "Dry-run the probes before sealing: only the reference command is run"
as validator crosscheck --dry-run
as validator prepare M1 --file tests/acceptance/cases/m1.yaml --file tests/acceptance/cases/holdout.yaml \
  --file tests/acceptance/probes/m1.yaml
as validator validate --milestone M1
returned validator "M1: capture reference results, write the acceptance list"
as "" seal --milestone M1
as "" milestone M1 in_progress

step "3  The implementer delivers a first version; local evaluation"
as "" tick
delegate implementer "M1: implement readstats"
cp -R "$here/candidate/." "$P/"
echo "The implementer tries to edit the acceptance list and to read the holdout data:"
attempt implementer Edit tests/acceptance/cases/m1.yaml
attempt implementer Read holdout/h1/input/reads.fq.gz
try as implementer eval

step "4  Fix the first bug (switch to a decoder that reads multiple gzip members); local evaluation"
perl -pi -e 's/GzDecoder/MultiGzDecoder/g' "$P/src/main.rs"
try as implementer eval
returned implementer "M1: implement readstats"
try as "" report

step "4b Cross-check: inputs outside the list. There is no second implementation, so the implementation is compared directly with the reference script"
try as "" crosscheck
echo
echo "Finding created automatically (with the reduced input that reproduces it):"
xc=$(grep -l '^source: "crosscheck:' "$P"/validation/findings/F*.md | head -1)
sed -n '/^## Symptom/,/^## Expected/p' "$xc" | sed '$d'
repro=$(sed -n 's/^repro: "\(.*\)"/\1/p' "$xc")
echo "Reduced input ($repro/input/reads.fq.gz):"
gzip -dc "$P/$repro/input/reads.fq.gz"

step "4c Performance evidence: declare one benchmark; measure the implementation, the reference script, per-stage time and hardware counters"
delegate perf "M1: performance evidence"
"$here/make-reads.sh" 31 400000 0 "$P/benchmarks/data/reads-400k"
mkdir -p "$P/benchmarks/benches"
cp "$here/checks/bench.yaml" "$P/benchmarks/benches/whole.yaml"
try as perf bench
returned perf "M1: performance evidence"

step "5  Evaluator: the researcher puts in the holdout data and captures its reference results with the reference software"
# Make the timed reference run long enough to distinguish work from process startup.
"$here/make-reads.sh" 23 480000 0.2 "$E/holdout/h1/input"
veriport -C "$E" capture --replayable --input holdout/h1/input --out holdout/h1/oracle -- \
  readstats.sh {input} {out}

step "6  Submit for independent evaluation"
try as "" submit
echo
echo "Finding created automatically (failures on holdout data carry no specific differences):"
sed -n '/^## Symptom/,/^## Expected/p' "$(ls "$P"/validation/findings/F*.md | tail -1)" | sed '$d'

step "7  Fix the second bug (bases are case-insensitive); submit again"
as "" tick
delegate implementer "fix the problems found by the cross-check and the holdout data"
echo "The implementer tries to write an attestation itself:"
attempt implementer Write validation/attestations/fake-signed.json
perl -pi -e "s/seq\.contains\(&b'N'\)/seq.iter().any(|base| base.eq_ignore_ascii_case(&b'N'))/; s/matches!\(base, b'G' \| b'C'\)/matches!(base, b'G' | b'C' | b'g' | b'c')/" "$P/src/main.rs"
try as implementer eval
returned implementer "fix the problems found by the cross-check and the holdout data"
try as "" submit
try as "" crosscheck

step "7b After agreement: re-run the benchmark, record the reference software's own issues, write down advice"
delegate perf "performance evidence and advice"
try as perf bench
echo "Record the reference software's own issues (reproduced as they are, not fixed):"
as triager issue new --kind assumption --affects-results unknown \
  --title "only N and n count as unknown bases; the other IUPAC ambiguity codes are treated as ordinary bases" \
  --evidence "the regular expression on line 22 of references/readstats.sh is /[Nn]/" \
  --impact "reads containing ambiguity codes such as R or Y pass the filter and count toward the denominator of the GC fraction; rare in routine sequencing data, common in assembled or merged sequences" \
  --related "A0002"
as triager issue new --kind bug --affects-results yes \
  --title "on empty input the mean length and GC fraction are printed as 0 instead of raising an error or marking the value missing" \
  --evidence "line 30 of references/readstats.sh: prints 0 when the denominator is 0" \
  --impact "an empty file, or a sample whose reads are all filtered out, gets gc_fraction 0.000000, indistinguishable from a true 0% GC"
as perf advice new --kind performance --changes-results no \
  --title "move decompression to its own thread, in parallel with filtering" \
  --basis "per-stage time of benchmark whole-400k: the read stage dominates" \
  --gain "read and filter overlap, so total time should drop; by how much has to be measured" \
  --cost "adds a thread and a bounded queue; the statistics do not depend on order, so results are unchanged"
as perf advice new --kind correctness --changes-results yes \
  --title "extend the has-N test to all IUPAC ambiguity codes" \
  --basis "R0001: the reference script filters only N and n; ambiguity codes such as R or Y are treated as ordinary bases and count toward the denominator of the GC fraction" \
  --gain "reads containing ambiguity codes no longer affect the GC fraction" \
  --cost "reads_kept and gc_fraction will differ from the reference script; the researcher has to decide whether to deviate"
returned perf "performance evidence and advice"

step "8  The triager verifies and closes the findings, the milestone is marked passed, the report is written"
delegate triager "verify and close all findings"
perl -pi -e 's/^class: untriaged/class: bug/; s/^status: open/status: fixed/' "$P"/validation/findings/F*.md
returned triager "verify and close all findings"
as "" milestone M1 passed
try as "" report --gate

step "8b What happens next is up to a person: an agent cannot decide for the researcher; the researcher decides in a terminal"
echo "-- The triager tries to decide by itself to fix an issue in the reference software:"
try as triager decide R0001 --decision fix --by "Xu"
echo "-- The researcher decides in person, in a terminal (not through an agent):"
veriport -C "$P" decide R0002 --decision upstream --by "Xu" --note "stay consistent, report upstream"
veriport -C "$P" decide A0002 --decision decline --by "Xu" --note "do not deviate from the reference software for now"
try veriport -C "$P" issue list
try veriport -C "$P" report | tail -2

step "9  Three lines of defense of external oversight"
echo "-- Change the code after the evaluation: the result is void at once:"
echo "// a change made after the evaluation" >> "$P/src/main.rs"
try veriport -C "$P" report | sed -n '2,$p'
perl -ni -e 'print unless /a change made after the evaluation/' "$P/src/main.rs"

echo
echo "-- Alter a signed attestation:"
signed=$(ls "$P"/validation/attestations/*-signed.json | tail -1)
perl -pe 's/\\"cases_run\\":2/\\"cases_run\\":9/' "$signed" > "$P/validation/attestations/forged.json"
try veriport -C "$P" report | sed -n '2,$p'
rm "$P/validation/attestations/forged.json"

echo
echo "-- Alter a sealed reference result, then submit:"
cp "$P/tests/oracle/dev-small/stats.tsv" "$work/stats.backup"
echo "reads_in  1" > "$P/tests/oracle/dev-small/stats.tsv"
try veriport -C "$P" submit
cp "$work/stats.backup" "$P/tests/oracle/dev-small/stats.tsv"

step "Gate  Another project: the reference software is actively maintained and already fast"
G=$work/gate
veriport -C "$G" init --request "rewrite fasttool in Rust"
try veriport -C "$G" worth set --maintenance active --maintenance-evidence "a release last month; issues get a reply within a week" \
  --efficiency high --efficiency-evidence "C with SIMD, multithreaded, already the fastest of its kind in public benchmarks"
echo "Approve the contract (should be refused):"
try veriport -C "$G" approve --by demo
try veriport -C "$G" report
echo "An agent decides to proceed on the researcher's behalf (should be blocked):"
printf '{"cwd":"%s","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"veriport decide W --decision proceed --by Xu"},"agent_type":null}' "$G" | veriport guard || true
echo "The researcher decides in person to proceed:"
veriport -C "$G" decide W --decision proceed --by "Xu" --note "needed on machines without AVX"
veriport -C "$G" worth

step "Done"
try veriport -C "$P" status
echo
echo "Timeline (veriport log, or veriport-ui $P --timeline):"
veriport -C "$P" log --limit 12
echo
# The negative control runs are over. A successful demo must pass the real gate.
veriport -C "$P" report --gate
echo "Report: $P/validation/REPORT.md"
