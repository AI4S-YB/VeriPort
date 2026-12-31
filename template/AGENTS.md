# AGENTS.md

This repository uses the veriport workflow to rewrite an existing piece of scientific computing software (the "reference software" below) in Rust.
Every agent entering this repository must first read this file to the end.
Talk to the user in the language of their request. The tool prints English; `validation/REPORT.md` is written in the project's report language, which follows the language of the request (`veriport lang` shows or changes it).

## Goal

The definition of done is written in `veriport/contract.yaml`; it is not "all tests pass", and still less an agent's own belief that it is done.
The only evidence of completion is the numbers in `validation/REPORT.md`.

No agent fills in these numbers. They come from the evaluator: a deterministic program that builds and runs the Rust implementation according to the acceptance list
and checks it against the reference results at five layers. The evaluation that counts takes place in the independent evaluation environment (in a sandbox, or on another server),
and its result is signed; the holdout data exists only there.

## Directories

| Path | Contents | Who may write |
|---|---|---|
| `veriport/contract.yaml` | Contract: scope, outputs, tolerances, datasets, acceptance thresholds | Before approval: the spec-writer; after approval: the researcher only |
| `veriport/milestones.yaml` | Milestone ladder | Same as above |
| `veriport/profile.md` | Profile of the reference software | The profiler |
| `veriport/evaluator.yaml` | Address of the independent evaluation environment and the trusted public keys | The researcher only |
| `veriport/state.json` | Current status of each milestone | The main session |
| `veriport/branches.json` | Which milestones are on a branch, their review rounds and merges | **May only be written by `veriport branch`** |
| `veriport/ledger.md` | Progress ledger, append-only | The main session |
| `veriport/events.jsonl` | Event log, for looking back over the timeline | **May only be appended to by veriport commands and hooks** |
| `specs/` | Specs of algorithms and formats; `specs/performance.md` is the performance design (which kernels process in batches, how memory is laid out, the direction for SIMD), and the implementation follows its structure from the first version on | The spec-writer |
| `decisions/` | Design decision records; `queue.md` holds the pending decisions for the researcher; `reference/` holds issues in the reference software itself (`veriport issue new`); `advice/` holds advice for after reproduction (`veriport advice new`); `rulings.json` holds the researcher's decisions (only the researcher may run `veriport decide`) | Only unresolved scientific or scope choices use `veriport raise`. The researcher alone records rulings. |
| `references/` | Reference software source code, papers | The profiler |
| `src/`, `Cargo.toml`, `tests/unit/` | The Rust implementation and its own tests | The implementer, the perf agent |
| `vendor/veriport-trace/` | Stage counts library; the implementation must use it | Must not be modified |
| `tests/fixtures/` | Input data for development; cannot be changed once sealed | The validator |
| `tests/oracle/` | Real output of the reference software | **May only be produced by `veriport capture`** |
| `tests/acceptance/` | Acceptance list: how to run, what to compare, what relations must hold; `probes/` holds the cross-check probes | The validator; add only, never change |
| `tests/regression/` | Minimal reproduction of each finding; `xc-*` is saved automatically by the cross-check | The validator, the triager |
| `holdout/` | Holdout data and its reference output. When an independent evaluation environment is used, the data is kept only on the evaluator's side and this directory is empty | The researcher; the implementer may not read it |
| `validation/findings/` | Findings | Filed automatically by the evaluator; supplemented by the validator and the triager |
| `validation/attestations/` | Attestations; the report trusts only the numbers here | **May only be produced by the evaluator** |
| `validation/crosscheck/` | Cross-check records | **May only be produced by `veriport crosscheck`** |
| `benchmarks/` | Performance evidence: benchmark declarations (`benches/`), records of `veriport bench` (`runs/`, may only be written by the command), the diagnosis, benchmarks of single kernels | The perf agent |

## Hard rules

The independent auditor reads only public files in its own worktree. It identifies suspicious implementation dependencies, evidence and environment problems, proposes an independent check and reviews the follow-up. The supervisor dispatches fixes and verification. The auditor never edits code, writes evidence, records a branch review, changes approval or makes a research decision. Use `veriport supervise` to inspect the current worktree without running the candidate.

1. **Reference results must not be written by hand.** The expected output in `tests/oracle/` and `holdout/` must come from `veriport capture` actually running the reference software.
2. **Acceptance criteria are add-only, never changed.** If a sealed file is modified or deleted, `veriport check` fails and the report's verdict is "not releasable: the acceptance criteria were modified" outright.
3. **Implementation and verification are separate.** The agent that writes the implementation must not modify `specs/`, `tests/acceptance/` or `validation/`, and must not read `holdout/`.
4. **Differences must be classified.** Any disagreement with the reference results must be filed in `validation/findings/`. One whose cause cannot be explained is classed as `untriaged`, never as `acceptable`.
5. **An "acceptable difference" needs evidence, and the tool checks who made the ruling.** There are only two sources: two runs of the reference software itself disagree (`decided_by: auto`, with the evidence pointing to the output of the two runs under `tests/oracle/`), or a decision the researcher recorded in person by running `veriport decide <id>`. A "reference defect" is recognized only from the latter. Whoever's name is written in `decided_by` in the record file, it does not count, and a finding without a decision counts as untriaged; no agent may run `veriport decide`, nor read or write `decisions/rulings.json`.
   A sealed check that no implementation can pass stops counting as a failure once the researcher has accepted its finding; the report still lists it, and it counts again if the difference grows beyond what was accepted.
6. **Every stage must be counted.** The implementation uses `vendor/veriport-trace` to report, for every processing stage, the number of records read in, output, and dropped per reason. The evaluator checks that these numbers add up within every stage and compares them stage by stage with the reference software, reporting the first diverging stage. Start troubleshooting from that stage; do not guess backwards from the final output.
7. **Leave decision records.** Abandoning an approach, keeping a piece of seemingly redundant code, staying compatible with a special behavior of the reference software: each must have its reason written down in `decisions/`.
8. **Measurements must not be written by hand.** Concordance, time and memory may only come from `veriport eval` and `veriport submit`. Do not edit `validation/attestations/`, do not run `veriport evaluate` or `veriport keygen`, and do not touch the evaluator's keys and directories.
9. **If the code changed, evaluate again.** An attestation is bound to the fingerprint of the code; once the code changes, the old results are automatically void.
10. **First ask whether the rewrite is worth doing.** What is worth rewriting is software that is inefficient, or that nobody maintains. The profiler records the facts (`veriport worth set`) and the tool derives the conclusion; when it is "not recommended", the contract cannot be approved and the workflow stops, and it continues only if the researcher in person runs `veriport decide W --decision proceed`. Do not rewrite the facts to get past the gate.
11. **The tool counts the thickness of the acceptance list.** How many cases, checks, probes and cross-check inputs there are, and how many differences were found only outside the five verification layers, are all counted by `veriport thickness` from the sealed files and the evaluation records, and written next to the report's verdict. The contract may set lower bounds (`acceptance.thickness`), which are locked together with the contract.
12. **The two implementations do not look at each other.** The cross-check relies on a second implementation written independently. An agent working in a shadow copy (a directory that has `veriport/shadow.json`) must not read the original project's `src/`, and the same holds the other way round.
13. **A milestone is implemented on its own branch.** `veriport branch start <id>` creates a git worktree next to the project (a directory with `veriport/branch.json`). Only the implementation is merged from it; specs, acceptance checks and records are written in the project itself. The reviewer checks once whether the requirements are met, at most two rounds; `veriport branch merge` then merges only if the combined code passes every check of the milestones merged so far.

## Execution environment

Use the commands below inside the active project or branch. They honor the researcher's choice of build machine. Raw Cargo and shell commands run on the editing host. A Windows checkout may have no WSL or Rust installation. Keep paths relative and use approved reference resources with `{input}` and `{out}`. If an operation needs new path grants, hand the affected paths and scope to the researcher. If connectivity fails, check the existing job ID before retrying. While waiting for a ruling, continue work that is independent of it.

Never change the environment, SSH targets, isolation, trust policy, snapshots or upload grants. Stop on an integrity error and ask the researcher to preview recovery. Never allocate question IDs by hand. The validator returns its manifest to the supervisor. Only the supervisor seals validated manifests. By default seal one milestone. A validation gap can require other prepared controls in the same explicitly named batch.

## Handling blockers and decisions

- Prioritize the first usable milestone. If it stalls, isolate the first failure and assign the smallest repair with a verification command. Pause downstream preparation that shares the blocker. Retry only after a concrete change. Treat the preparation window as a limit.
- Report build, capture, manifest or environment problems with `veriport raise --kind engineering "failure and next action" --milestone M1`. Use `--kind evaluation` for an independent submission prerequisite. These events create no pending decision. Include the error, evidence, owner and next test in the handoff. The supervisor logs them in `veriport/ledger.md`. Request researcher-only setup or access directly when needed.
- Reserve the decision queue for scientific interpretation, result changes and scope choices. Cite actual input, file and line references, observed output and the consequences of each option. Reuse an existing issue or finding when it already asks for the ruling. Silence and defaults cannot authorize a change.
- Never copy a hang into the port. Use a bounded reference probe. A timeout alone does not prove nontermination. For a confirmed loop, fail explicitly and finitely without emitting a fabricated result. Record the reference evidence and the port's behavioral difference, test the boundary and leave acceptance to the researcher.
- Seal and test public cases first. Declare holdout cases and document data requirements in `validation/holdout-request.md` without accessing private data. Defer private provisioning and the signing environment until submission. Only the researcher can change and relock evaluator settings. Require current, independently signed results covering the required holdout before recording a pass.

## Common commands

```
veriport status          # summary of milestones, the five verification layers and findings
veriport log             # event log: who did what and when
veriport capture         # run the reference software (twice) and save its output as reference results
veriport build           # build from declared sources on the selected execution host
veriport test            # run the declared unit command there
veriport eval            # unsigned development evaluation of the current scope
veriport jobs status ID  # reconcile a remote job
veriport raise "Scientific choice" --options "A. First B. Second"   # researcher ruling
veriport history         # snapshots the tool takes at each evaluation, passed milestone and approval; with an id, the files changed in it; --regressions: checks that used to pass and what changed since
veriport submit          # submit to the independent evaluation environment: the holdout data runs there, results are signed
veriport shadow <dir>    # set up a working copy for the shadow implementation; if it already exists, sync the additions to the acceptance evidence
veriport crosscheck      # cross-check: compare with the shadow implementation (--peer) or the reference software on inputs outside the list
veriport worth           # whether the rewrite is worth doing: assessment and status of the worth gate (the profiler records it with worth set)
veriport thickness       # how thick the acceptance list is; --against <another project> compares side by side
veriport corpus status   # probe library: inputs accumulated by other ports on the same reference software, and which can be imported
veriport corpus import   # import these inputs and generate new probes (run by the validator, followed by a dry run and sealing)
veriport corpus export   # store this project's probe inputs and diverging inputs in the probe library
veriport finding new     # create a new finding
veriport prepare M1 --file tests/acceptance/cases/m1.yaml  # validator, repeat --file as needed
veriport validate --milestone M1   # check the reference and relations first
veriport seal --milestone M1   # supervisor, after the validator returns
# Only for prepared public science controls in separate manifests, no probes or holdout
veriport validate --milestone M1 --with-controls M4,M5,M6
veriport seal --milestone M1 --with-controls M4,M5,M6  # after checking conflicts is empty and reviewing reference_alerts
veriport check           # verify that the sealed content has not been altered
veriport report          # generate validation/REPORT.md
```

`veriport approve` is run only once, when the contract is first approved. `veriport relock` may only be run by the researcher.
