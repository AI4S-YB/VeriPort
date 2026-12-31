<div align="center">

# VeriPort

**A second life for the scientific tools everyone uses and nobody maintains.**

One sentence in. A Rust rewrite out, checked against the real output of the original<br/>
by an evaluator the coding agent cannot reach.

[![License: MIT](https://img.shields.io/badge/license-MIT-2563eb.svg)](LICENSE)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-b7410e.svg)](rust-toolchain.toml)
[![Claude Code plugin](https://img.shields.io/badge/Claude%20Code-plugin-6b4fbb.svg)](.claude-plugin/plugin.json)
[![Status: early](https://img.shields.io/badge/status-early-9a6700.svg)](#status)

**English** · [简体中文](README.zh-CN.md) · [Cite VeriPort](#citation)

</div>

```
/veriport:port rewrite calculate_map_resolution.sh in Rust
```

![The cast and the timeline of a run](docs/cast.png)

## Why

Every lab depends on tools that nobody maintains any more: the awk script from a 2014 paper, the Perl pipeline whose author has moved on, the Java utility that no longer builds. They still sit in the methods sections of new papers. They are slow, they break on new systems, and nobody dares to touch them, because nobody can say what would change in the results.

VeriPort is for those tools. It is not for rewriting mature software that is actively maintained and already fast, such as BWA or STAR: there the rewrite adds risk without adding value, and the first gate of the workflow stops it (see [The first gate](#the-first-gate-is-it-worth-rewriting)).

A coding agent can port a bioinformatics tool to Rust in an afternoon. Whether the port still computes the same science is a different question, and "all tests pass" does not answer it when the agent wrote the tests.

VeriPort grew out of [a Perspective on AI-assisted Rust development for bioinformatics](https://doi.org/10.48130/gcomm-0026-0018), which named three ways such ports go wrong. Each one is answered here by a mechanism, not by an instruction to the model:

| Failure mode | What it looks like | What VeriPort does |
|---|---|---|
| **Layer misidentification** | The parser is rewritten five times; the bug was in gzip reading | Every stage reports how many records went in, came out and were dropped. The evaluator names the **first diverging stage** |
| **Semantic drift** | A faster version quietly changes rounding or input-order dependence | Five layers of verification against the reference software's real output, plus cross-checks on inputs nobody wrote a test for |
| **Goal substitution** | "Make the tests pass" becomes the goal | The agent that writes code cannot edit the acceptance list, cannot see the holdout data, and cannot produce the numbers in the report |

## How it works

```mermaid
flowchart LR
    R(["One sentence"]) --> P["Profile<br/>the reference software"]
    P --> W{"Worth<br/>rewriting?"}
    W -- "not recommended" --> H1[["Researcher decides"]]
    W -- yes --> C["Contract and milestones<br/>approved, then locked"]
    C --> V
    subgraph M ["For each milestone, several side by side"]
        direction LR
        V["Validator<br/>acceptance list"] --> I["Implementer<br/>on its own git branch"]
        I --> RV["Reviewer<br/>requirements met?"]
        RV -. "unmet, at most 2 rounds" .-> I
        RV --> MG["Merge<br/>only if every check passes"]
        MG --> E["Independent evaluator<br/>five layers, signed"]
        E --> T["Triager<br/>classify each difference"]
        T -. "bugs" .-> I
    end
    T --> X["Cross-check<br/>inputs outside the list"]
    X --> F["Performance<br/>diagnose, then optimize"]
    F --> REP["Report"]
    REP --> H2[["Researcher decides"]]
```

**Milestones run side by side.** Each milestone says which others it builds on. Those that do not need each other are worked on at the same time, two by default and as many as you set, each in its own git worktree. The reviewer only answers whether the requirements are met, at most twice per milestone. Then the tool merges one branch at a time: it first brings the merged code into the branch, runs every check on the combination, and changes the project only if all of them pass.

Four things keep the loop honest:

- **Roles with enforced permissions.** A hook checks every tool call. The implementer cannot touch specs or acceptance checks; the validator cannot touch the implementation; nobody can hand-write a reference result.
- **A hash lock.** Once the contract is approved, it and all acceptance evidence are append-only. A modified file turns the verdict into *not releasable*.
- **An independent evaluator.** The evaluation that counts runs in a sandbox directory or on another server, with holdout data that never exists on the development machine. It returns a signed attestation bound to the exact code it measured.
- **Decisions that only a person can make.** `veriport decide` is refused to every agent. A decision written into a file by an agent is ignored and called out in the report.

## The first gate: is it worth rewriting?

Before any contract is drafted, the profiler records three facts about the reference software, each with its source: how well it is maintained, how efficient it is, and whether a maintained, faster implementation with the same output already exists. The tool derives the answer from those facts; an agent cannot fill it in.

| Facts | Answer |
|---|---|
| Inefficient and unmaintained | Worth rewriting |
| Inefficient, or unmaintained | May be rewritten |
| Actively maintained, and efficient enough | Not recommended |
| A maintained, faster implementation already exists | Not recommended |

On "not recommended" the workflow stops: the contract cannot be approved and nothing is implemented. Only the researcher can override it, in person, on the Decisions page of the app or with `veriport decide W --decision proceed --by <name>`.

## The cast

Eight role agents, a supervisor, and the two parties that are never an agent. The desktop app gives each one a face so a run can be read at a glance.

| Role | Does | Cannot |
|---|---|---|
| **Supervisor** | Dispatches roles, advances milestones, keeps the ledger | Write code or acceptance checks |
| **Profiler** | Builds and runs the reference software; records whether a rewrite is worth it | Draft the contract |
| **Spec-writer** | Contract, specs, milestones | Judge whether the rewrite is worth it |
| **Implementer** | Writes the Rust implementation | See holdout data, edit specs or checks |
| **Validator** | Declares what to check, in YAML; captures reference results | Edit the implementation |
| **Independent auditor** | Checks for dependencies on the test environment, inspects evidence and proposes a recheck | Edit files, run commands, see holdout data or decide for the researcher |
| **Reviewer** | Checks whether a milestone branch meets its requirements, at most two rounds | Change any file, ask for anything the requirements do not say |
| **Triager** | Classifies every difference; records the reference software's own issues | Record a ruling on the researcher's behalf |
| **Perf agent** | Diagnoses first, then optimizes one thing at a time with evidence | Change results without a ruling |
| **Evaluator** | Builds, runs, compares, signs | *(a deterministic program, not a model)* |
| **Researcher** | Approves, rules, decides what happens next | *(you)* |

### What a high pass count can hide

A program can pass 486 of 488 checks while searching the test directory to reproduce an error message. In a real Pi run, each implementer, validator or performance handoff triggers a separate audit in that worktree. The timeline shows evidence, impact and a proposed recheck. The supervisor routes technical fixes to the relevant role. The researcher decides how to handle scientific discrepancies in the reference.

Run `veriport supervise` in the project or milestone branch, optionally with `--json`, for a read-only local inspection without a model call. VeriPort blocks merging or submitting Rust code with a recognized dependency on test paths. Dynamically constructed paths can escape detection, so repeat the check in a clean directory. See [Independent audits](docs/pi.md#independent-audits).

## Five layers of verification

The validator never writes test code. It declares checks; the evaluator executes them.

| Layer | Question it answers |
|---|---|
| **Unit** | Do the functions behave as intended? |
| **Differential** | Does the port reproduce the reference software's outputs and per-stage record counts? |
| **Property** | Is it deterministic, independent of thread count, and does every stage conserve records? |
| **Metamorphic** | When the input is shuffled, split into gzip members or duplicated, does the output change the way it should? |
| **Holdout** | Does it generalize to data nobody saw during development? |

A layer with no checks is itself a reason the contract is not met. Every failed check becomes an untriaged finding automatically.

An optional **sixth layer of scientific checks** tests both the reference and the candidate against independently derived values or the handedness of four landmarks. Declare `science` in a public case and run `veriport validate` before porting. `acceptance.require_science` is on by default, and only you can approve a contract that turns it off. While it is on, the contract is met only with at least one control that quotes an original definition, and a candidate that passes every control except where you ruled to keep an error of the reference. Reports mark missing controls as unverified. [Examples](examples/science/README.md) cover a sign reversal and a historical weighted contrast error in DESeq2 1.48.1.

Beyond the list, **cross-check** generates hundreds of mutated inputs, runs two independent implementations against each other, lets the reference software adjudicate disagreements, and shrinks each one to a minimal reproduction. On the first real target it found a bug that all five layers had passed.

**[GAP case study (Chinese)](https://github.com/AI4S-YB/VeriPort/blob/main/docs/case-studies/gap-v0.6/README.md)** · Two Rust implementations each produced 24 transcript sequences. The files differed in size by one byte. Replaying the input showed that the reference rejected it before producing any sequences. The study includes seven cross-check runs, individual scientific controls, benchmarks and a script to verify the reported numbers.

## What the report says

The verdict is one of six, and the tool never says "ready for release":

| Verdict | Meaning |
|---|---|
| **Not recommended** | The reference software is maintained and already fast, or a faster maintained implementation exists. The flow stops before any code is written until the researcher decides |
| **Declined** | The researcher decided not to rewrite |
| **Not approved** | The contract has not been approved yet |
| **Not met** | Something is missing or failing; the report lists exactly what |
| **Not releasable** | Locked acceptance evidence was modified |
| **Meets the contract** | Every check passed in an independent, signed evaluation. Pending researcher review |

"Meets the contract" means the port agrees with the reference software. It does not mean the reference software is right. So the report continues with:

- **How much weight the verdict carries**: the thickness of the acceptance list (cases, checks, probes, cross-check inputs, and differences found only *outside* the list), counted by the tool.
- **Issues in the reference software itself**: suspected bugs and hard-coded assumptions that were faithfully reproduced, each with evidence and its effect on results.
- **Performance evidence**: time, memory, hardware counters and per-stage timing, with outputs verified.
- **Advice after reproduction**: what to do next, split into changes that keep the output identical and changes that do not.

Each of those ends in a decision for the researcher: `veriport decide R0001 --decision keep|fix|upstream --by <name>`.

## Quick start

**Windows desktop preview** supports editing on Windows and running builds, tests and verification on Linux over SSH. Extract the ZIP and open `bin\veriport-ui.exe`. In Setup choose local scheduling or a [Linux scheduler](docs/execution-guide.md). WSL is optional. [Windows setup](docs/getting-started.md#windows-desktop-experimental) · [Migration and acceptance](docs/execution-acceptance.zh-CN.md)

Setting up for a first real run, step by step: **[Getting started](docs/getting-started.md)**. On macOS, download the archive from [Releases](https://github.com/AI4S-YB/VeriPort/releases), open `VeriPort.app` and follow its Setup tab: the command line is only needed to prepare the holdout data. On Linux, and on Windows with WSL, download the Linux archive and run `start-web.sh` in it: the same pages open in your browser. The command-line version, in short:

Requires Rust 1.100 or later and an agent to do the work: [pi](https://pi.dev), the open-source agent that `veriport launch` drives by default, or [Claude Code](https://claude.com/claude-code), which the desktop app uses and `--agent claude` selects. See [Running VeriPort with pi](docs/pi.md).

```bash
git clone https://github.com/AI4S-YB/VeriPort.git && cd VeriPort
cargo install --path crates/veriport-cli
cargo install --path crates/veriport-ui     # optional: the desktop app
```

Set up the independent evaluator once (the same machine works for trying it out; use a separate server before you rely on a result):

```bash
veriport keygen      # on the evaluator: prints a public key, keeps the private key
# on the development machine, in ~/.config/veriport/evaluator.yaml:
#   public_keys: ["<public key>"]
#   ssh: "eval@server"                 # empty: the evaluator is a directory on this machine
#   remote: "/srv/veriport/{project}"
```

Then start a port, either inside Claude Code:

```bash
claude --plugin-dir .
```
```
/veriport:port rewrite fastx_trimmer in Rust
```

or headless, in the background, with any model your gateway serves:

```bash
veriport doctor                                   # checks pi, Claude Code, the plugin and the model gateway
veriport -C ~/ports launch --request "rewrite fastx_trimmer in Rust" --model <model> --permission-mode bypassPermissions
veriport -C ~/ports runs                          # what each role is doing right now
```

`veriport launch` drives pi by default; add `--agent claude` to use Claude Code. `bypassPermissions` lets the model run commands without asking, which a port needs in order to build and run the reference software. Use it only in a directory and on a machine you are willing to hand over.

Watch it, and read the result:

```bash
veriport status          # milestones, five layers, findings
veriport log             # who did what, and what was blocked
veriport history         # the saved versions of the project and what changed in each
veriport report          # writes validation/REPORT.md and prints the verdict
veriport-ui ~/ports      # the same, in a window
```

To see the whole loop in two minutes without a model, replay the bundled example. It plants two bugs: one is caught by a metamorphic check and located to the reading stage, the other is invisible on development data and is found by cross-check.

```bash
cargo build && VERIPORT=target/debug/veriport examples/readstats/demo.sh /tmp/veriport-demo
```

## The desktop app

Built with [GPUI](https://www.gpui.rs). Nine pages over the same data and the same logic as the command line: **Setup** (choose a scheduler, build host and evaluator, then install the tools needed on this machine), **Models** (connect a service by base URL and API key, then give each agent its own model), **Tasks** (start, watch, stop, resume and delete tasks, clean up their folders, and review a round that fell short to start the next one from it), **Agent activity** (filter by role, expand calls and results, manage tool approvals or open the live terminal), **Decisions** (what only you can decide, and approving the contract), **Documents** (read the contract, specs, reasons and report; change the specs at any time and the contract until it is approved), **Overview** (verdict, milestones, five layers, findings), **Timeline** (every evaluation, every blocked action, every hand-off between roles) and **History** (the saved versions of the project, what changed in each, and going back to one).

![Claude Code directing the role agents in the Terminal page](docs/terminal.png)

**Browser access** is available through `veriport hosted connect` from Windows, Linux or macOS. This opens an SSH tunnel to the Linux scheduler and prints a one-time link. On Linux, macOS or WSL you can also run `veriport web` directly for a local session.

| Run | Overview |
|---|---|
| ![Run page](docs/launch.png) | ![Overview](docs/dashboard.png) |

The app is in English or Chinese: switch with the button at the top right, and it remembers the choice.

## Languages

| What | Default | How to change it |
|---|---|---|
| Command-line output | English | `veriport --lang zh …` or `VERIPORT_LANG=zh` |
| `validation/REPORT.md` | The language of your request | `veriport init --report-lang en\|zh`, `veriport lang zh`, or `veriport report --language zh` for one report |
| Desktop app and web page | English; the first time, the web page follows the browser | The language button at the bottom left (remembered), `veriport-ui --lang=zh`, or `VERIPORT_LANG=zh` |
| Agent prompts | English | Fixed. They quote the English output, so leave the agents' environment at the default |

## Commands

<details>
<summary>All commands (every one accepts <code>-C &lt;dir&gt;</code>)</summary>

| Command | Purpose |
|---|---|
| `veriport init --request "…"` | Create a project from the built-in template |
| `veriport doctor` | Detect pi, Claude Code, git, the plugin, the model gateway and its models |
| `veriport web` | Open VeriPort in the browser. Denied to every agent |
| `veriport launch` / `runs` / `runs stop <id>` | Start a headless port in the background; list runs and what they are doing; stop one |
| `veriport worth` / `worth set …` | The first gate: is the rewrite worth doing. The profiler records facts with sources; the tool derives the conclusion |
| `veriport approve` | Approve and lock the contract |
| `veriport capture --input … --out … -- <command>` | Run the reference software and keep its output, time, memory and stage counts as a reference result; it runs twice to find output it does not reproduce itself |
| `veriport seal` | Seal new reference results, inputs and acceptance checks; refuses a case that compares output the reference software does not reproduce itself |
| `veriport eval` | Run the five layers in place; unsigned |
| `veriport submit` | Send the current code to the independent evaluator and fetch a signed attestation |
| `veriport crosscheck [--peer <dir>]` | Compare against a shadow implementation or the reference software on inputs outside the list |
| `veriport shadow <dir>` | Create the working copy for an independent second implementation |
| `veriport bench` | Performance evidence: time, memory, hardware counters, per-stage timing, output verification |
| `veriport issue new\|list` | Issues in the reference software itself |
| `veriport advice new\|list` | Advice after reproduction |
| `veriport decide <id> --decision … --by <name>` | A researcher's ruling. Refused to every agent |
| `veriport thickness [--against <project>]` | How thick the acceptance list is |
| `veriport corpus status\|import\|export` | The probe library shared by ports of the same software |
| `veriport lang [en\|zh]` | Show or set the language of the report |
| `veriport check` / `status` / `log` / `report [--gate]` | Verify the lock; summarize; show the event log; write the report |
| `veriport history [<id> [<id>]]` | The snapshots VeriPort takes with git at `init`, every evaluation, passed milestone and approval; the files changed in one, or between two |
| `veriport rollback <id> [--dry-run]` | Put the implementation back as it was in a snapshot. Refused to every agent |
| `veriport finding new\|list`, `milestone`, `tick`, `relock` | Bookkeeping |
| `veriport evaluate`, `keygen` | Evaluator side: receive, evaluate and sign; create the signing key |
| `veriport guard` | The hook entry point |

</details>

## Repository layout

| Path | What it is |
|---|---|
| `crates/veriport-core` | Project model, hash lock, guard, evaluator, sandbox, attestations, findings, report |
| `crates/veriport-cli` | The `veriport` command; also what the agent hook executes |
| `crates/veriport-ui` | The desktop app |
| `template/` | The starting repository of every port, embedded in the binary at build time |
| `template/vendor/veriport-trace` | A zero-dependency crate the port uses to report stage counts |
| `agents/`, `skills/`, `hooks/`, `.claude-plugin/` | The Claude Code plugin: one entry skill, eight role agents, the guard hook |
| `pi/` | The same guard and role agents for [pi](docs/pi.md): one extension and a note for the supervisor |
| `examples/readstats` | A complete small example with a replayable `demo.sh` |
| `docs/` | Getting started, the detailed guide and screenshots |

## Status

Early, and honest about it.

- **Validated end to end on one small target**: a 177-line bash + awk script (Aiden Lab's Hi-C map resolution calculator, last changed upstream in 2019), ported by several models. Larger unmaintained tools are the next targets and not yet the evidence.
- **One sentence is not yet fully unattended.** Holdout data has to be prepared by a person on the evaluator, by design.
- **Execution environments are in preview.** A Windows client used OpenSSH to reach isolated Linux services on the same computer. A synthetic example passed the signed evaluation. Separate computers, service accounts, power loss and real-model runs remain untested for this change.
- **Guard hooks cover cooperative agent tools.** Enforce isolation with restricted service accounts, an independently controlled evaluator and a verified sandbox or site runner. Keep signing keys and private cases inaccessible to the development account.

The full list of known limitations, and every mechanism in detail, is in the guide: [docs/guide.zh-CN.md](docs/guide.zh-CN.md) (Chinese).

## Development

```bash
cargo test --workspace --exclude veriport-ui
VERIPORT=target/debug/veriport examples/readstats/demo.sh /tmp/veriport-demo
claude plugin validate .
```

## Citation

If you use VeriPort in your research, please consider citing the following paper.

Xu, Z.-G., & Qin, G. (2026). LLM-assisted development of Rust for high-performance bioinformatics software: practices, workflows, and boundaries. *Genomics Communications*, 3(1), e018. [https://doi.org/10.48130/gcomm-0026-0018](https://doi.org/10.48130/gcomm-0026-0018)

<details>
<summary>BibTeX</summary>

```bibtex
@article{xu2026llm,
  author  = {Xu, Zhou-Geng and Qin, Guihui},
  title   = {{LLM}-assisted development of {Rust} for high-performance bioinformatics software: practices, workflows, and boundaries},
  journal = {Genomics Communications},
  year    = {2026},
  volume  = {3},
  number  = {1},
  pages   = {e018},
  doi     = {10.48130/gcomm-0026-0018}
}
```

</details>

## License

[MIT](LICENSE) © 2026 AI4S-YB
