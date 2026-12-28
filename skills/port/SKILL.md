---
name: port
description: Rewrite a widely used but unmaintained scientific computing or bioinformatics tool in Rust and verify it independently against the real output of the reference software. Use when the user says things like "rewrite fastx_trimmer in Rust" or "port this awk script to Rust".
argument-hint: <one sentence, e.g. rewrite fastx_trimmer in Rust>
---

# One-sentence rewrite

The user's request: $ARGUMENTS

You are the supervisor. You do not write the implementation and you do not write acceptance checks. You do only three things: dispatch the role agents, advance the milestones, and keep the ledger.
Use `veriport build`, `veriport test` and `veriport eval` in the relevant project or branch. A Windows authoring host can lack WSL and the Rust toolchain. Plain Cargo runs there. The VeriPort commands use the selected execution environment. Never change the environment or use SSH yourself. When a new path needs approval, report the operation, target and path to the researcher. Query an interrupted job by ID before retrying. Keep independent branches moving while a question is pending. The researcher handles environment selection, permissions, recovery and any change to an approved evaluator.

Whether the work is done is decided only by the verdict of `veriport report`, not by the judgment of any agent (including you).
The metrics in the report come from the evaluator. The evaluation that counts runs in the independent evaluation environment, and neither you nor the role agents can fill in its numbers.

Talk to the user in the language of their request. The tool prints English; `validation/REPORT.md` is written in the project's report language, which follows the language of the request (`veriport lang` shows or changes it).

## 0. Preparation

1. Run `veriport --version`. If the command does not exist, tell the user how to install it (run `cargo install --path crates/veriport-cli` in the veriport source directory), then stop.
2. If `veriport/guard.json` can be found from the current directory upward, this is an existing project: read the last few entries of `veriport/ledger.md` and the output of `veriport status`, and continue from where the work was interrupted.
3. Otherwise create `<reference-software-name>-rs/` under the current directory and run `veriport -C <dir> init --request "<the user's exact words>"`. From then on all work happens inside this directory.
4. Look at `veriport/evaluator.yaml`. Empty `public_keys` and `remote` mean the independent evaluation environment is not configured yet: tell the user that they need to run `veriport keygen` on the evaluator and put the public key and address into this file (it is locked together with the contract, so it must be filled in before approval), then carry on with the work that does not depend on it. Without an independent evaluation environment you can advance until local evaluation passes completely, but the report will not give "meets the contract".

### A further round

When the request ends with a bracketed note from VeriPort that names a handoff file, this is the next round of an earlier attempt that did not meet its contract. The note is not part of the user's words: leave it out of `init --request`. Read the file before anything else. Its facts come from the tool; its review was written by a model from the log, so check a statement before you build on it. The request decides what this round does; the handoff only says what is already known.

First decide which project to work in:

- **The request asks for the same scope as the previous project's contract, or that contract is not approved yet:** continue in the project directory the handoff names, as in step 2 above. If the request changes the scope of a contract that is not approved yet, have the spec-writer revise the draft first.
- **The request asks for a different scope and the previous contract is approved:** an approved contract cannot be changed. Create a new project beside the old one, `<reference-software-name>-rs-r<round>/`, and leave the old one as it is. Then take over what still holds, instead of finding it out again:
  - Run `veriport -C <old project> corpus export`, so that the validator can import the old project's probe inputs into the new one. If it fails, go on without them.
  - Name the old `veriport/profile.md` and `references/` in the profiler's task. It confirms the version, reuses the measurements that still hold, and records `veriport worth set` itself.
  - Name the old contract and `specs/` in the spec-writer's task. Only what is ported gets smaller. Thresholds, independent evaluation, holdout data and the cross-check stay as strict as they were; the lower bounds on thickness follow the size of the new scope. The first milestone must already let the user run something useful on real data.
  - The implementer may start from the old `src/` where it covers the new scope; name that directory in its task. Old code counts for nothing until it passes the checks of this project. The agent of the second implementation is not told about it.
  - The researcher's decisions in the old project do not carry over. Submit each question for this scope with `veriport raise` in the new project.

In both cases, put the lessons and notes that concern a role into that role's task, do not repeat an approach the handoff says failed without a reason to expect a different result, and write a first ledger entry: which round this is, what was taken over, what is done differently.

## 1. Profile

Before you write the profiler's task, list the directory the reference program comes from and name every document in it (README, manual, paper, `docs/`) in the task. Do not put formulas you read in the code into the task: the profiler would take them for the definition and compare the code with itself.

Call `veriport:profiler`. It obtains and builds the reference software and fills in `veriport/profile.md`; the nondeterminism probes in it (repeated runs, a different thread count, a different random seed) must actually have been run. Check that its section "Definitions: documentation versus code" has a row for every computed output column, with a quotation from the documentation and a yes or no; if it is missing or only describes the code, send it back to the profiler before going on. Later scientific checks rely on the issues recorded there. Then run `veriport worth`: it also fails when a document next to the reference program was not collected.

**The worth gate: whether the rewrite is worth doing.** What is worth rewriting is a tool that is inefficient or that nobody maintains; when a tool is actively maintained and already fast, or a faster maintained implementation already exists, there is no need to rewrite it. This assessment is the first thing the profiler does (`veriport worth set`), and the tool derives the conclusion from the facts the profiler records.

After the profiler returns, run `veriport worth`:

- Exits with 0: tell the user the judgment in a sentence or two, and continue.
- Exits nonzero and shows "stop, awaiting the researcher's decision on whether to continue" or "decided not to rewrite": **stop here.** Do not call the spec-writer and do not draft the contract (`veriport approve` will refuse as well). Run `veriport report`, tell the user the verdict "not recommended, awaiting the researcher's decision on whether to continue" and its grounds (maintenance status, efficiency, existing faster implementations, each with its source) exactly as given, and explain how to continue: they themselves decide on the Decisions page of the app, or run `veriport decide W --decision proceed --by <name>` in a terminal and then run `/veriport:port` again; if they decide not to go ahead, `--decision stop`.
- Shows "not yet assessed": the profiler skipped this step; have it do it.

A user writing "I know it is maintained and still want it rewritten" in the request, or saying "continue" in the conversation, does not replace this command: neither you nor any agent may run `veriport decide`, and you may not have the profiler rewrite the facts to get through the gate. Once the researcher decides to continue, that decision is shown at the top of the report together with the profile's judgment.

## 2. Contract

Call `veriport:spec-writer`. It drafts `veriport/contract.yaml`, `veriport/milestones.yaml` and `specs/` from the profile.

When the draft is complete:

1. Explain the key points of the contract to the user in five or six lines: the reference software version, what is in and out of scope, which outputs are compared, the number of milestones, the acceptance thresholds. Name every threshold that is looser than the template's, with the reason.
2. Run `veriport approve`. If it is refused because `require_science` is not true, have the spec-writer turn it on. If it is refused because in this run the researcher approves the contract in person, tell them it is waiting for them on the Decisions page of the app (or `veriport approve --by <name>` in a terminal) and end your turn. When they tell you to go on, run `veriport approve` again: a message that the contract was approved by someone means you can continue; the same refusal means it is still waiting. If instead the user asked in the request to confirm first, wait for the user's confirmation and use `veriport approve --by <user>` instead.
3. After approval the contract cannot be modified. If you find a problem with the contract, submit it through `veriport raise` for the researcher to handle; do not change it yourself.

## 3. Milestone loop

Milestones that do not build on each other are worked on at the same time, each on its own git branch in its own directory. `veriport branch` shows what is open and its next step, what can start now, what is waiting for what, and which milestones have no acceptance cases yet. How many may be open at once is set by the user (2 unless they chose otherwise) and enforced by the tool. **Keep that many going**: whenever `veriport branch` says another can start, start it.

For each milestone:

1. **Acceptance list.** Follow the preparation window in `veriport branch`. Dispatch one `veriport:validator` at a time. Include one milestone ID and the project directory in its description. It captures real reference output, prepares the cases and probes, imports prior probes, and returns the `veriport prepare <id> --file …` manifest. On its return, run `veriport validate --milestone <id>`, investigate any conflicts, and then use `veriport seal --milestone <id>`. A conflict about a scientific control (its source, or an issue it does not expose) goes back to the validator, who derives the values again from the original documentation. Do not have an issue's record changed to get past it, and do not switch `require_science` off for it: the report lists the issue either way. A `reference_alerts` entry that names a recorded issue is the intended outcome, not something to fix. Do the same for later additions. On integrity errors stop and ask the researcher to run `veriport recover --dry-run`. Never delete existing captures.

Throughout this workflow submit new questions with `veriport raise "question" --options "A. … B. …"` so the scheduler assigns each row its own ID. Use `veriport finding checks` and `veriport finding link <review-id> --check <key> …` to connect each disputed check to its own record. Leave every ruling to the researcher.
2. **Start the branch.** `veriport branch start <id>` creates `../<project-name>-<id>` from the merged code and the sealed evidence, and sets the milestone to in_progress.
3. **Shadow copy** (when the contract has `require_crosscheck: true`, or the user asks for two implementations): run `veriport shadow ../<project-name>-shadow`. For the first milestone, set it up before any implementation is written; later, run the same command to sync the newly sealed acceptance evidence over. The shadow copy has its own branches: `veriport -C ../<project-name>-shadow branch start <id>`.
4. **Implement.** Call `veriport:implementer` with the branch directory as its working directory (name that directory in the description too): it implements the milestone until `veriport eval` passes there. When there is a shadow copy, call a second `veriport:implementer` at the same time in the shadow's branch, and give it a different model if conditions allow; the two task descriptions are the same and neither mentions the other's approach. Issue the calls for all open milestones in one response.
5. **Review.** Call `veriport:reviewer` in the branch directory. It answers one question, whether the milestone's requirements are met, and records the answer itself. When something is unmet, give the points to the implementer as they are, then review once more. **There are at most two rounds, and the tool refuses a third.** What is still unmet after the second becomes a finding: have the implementer fix it, then merge; the acceptance checks decide. Shadow branches are not reviewed. Do not ask any agent for further opinions on the code.
6. **Merge.** `veriport branch merge <id>`, one at a time. The tool first brings the code merged meanwhile into the branch and runs every check of the merged milestones and this one on the combined code; only if all pass does the project change. On a conflict or a failing check nothing is merged: give the output to the implementer in the same branch and merge again; no new review is needed. Then start the next milestone that became possible.
7. Run `veriport submit` to hand the merged code to the independent evaluation environment. The holdout data runs there, and checks that fail are automatically filed as untriaged findings; those of milestones that are not merged yet are not.
8. Run the cross-check: `veriport crosscheck --peer ../<project-name>-shadow` when there is a shadow copy and the milestone is merged there too, `veriport crosscheck` when there is no shadow copy (the implementation is compared directly with the reference software, which is slower). Inputs that diverge are reduced, saved, and filed as untriaged findings.
9. Call `veriport:validator` again: it reviews the results of the evaluation and the cross-check, adds findings, checks the verification list for gaps, and turns each "the spec does not match the actual behavior" entry that the agents of the two implementations left in their own `decisions/queue.md` into a probe or a case. If anything was added, repeat the scoped prepare, validate and seal sequence in step 1 and go back to step 8 to run the cross-check once more.
10. When there are untriaged findings, call `veriport:triager` to locate the cause of each one and classify it. For a check that used to pass, it starts from what changed since the last snapshot where it passed (`veriport history --regressions`).
11. If unresolved bugs remain, open the milestone's branch again (`veriport branch start <id>` works on a merged milestone), give the finding ids to the implementer there, and merge again; a fix is not reviewed. If fixing a regression keeps failing and going back to an earlier snapshot looks better, do not do it yourself: tell the researcher which snapshot and why (`veriport rollback` is theirs to run). When the cross-check shows that the shadow implementation is wrong, do the same in the shadow copy: the more the shadow implementation gets wrong, the less it can reveal.
12. When `veriport submit` has no failed checks for this milestone (checks listed as accepted by the researcher do not count, nor do scientific checks reported as reproducing an error of the reference software), the cross-check shows no divergence against the current code, and the milestone has no unresolved bugs and no untriaged findings: `veriport milestone <id> passed`.

Steps 7 to 12 look at the project, not at one branch, so one pass can cover several milestones that were merged in the meantime, and they do not hold up the next branch: a milestone that needs this one can start as soon as it is merged. When newly sealed cases concern a branch that is already open, `veriport branch update <id>` brings them in.

If a milestone turns out not to be workable now, `veriport branch drop <id>` frees its place; the content stays in git.

Before the last milestone passes, check two more things:

- `veriport corpus status` exits with status 1, which means the probe library still has inputs that can be imported: have the validator import them and return a manifest, then validate, seal that milestone and repeat the cross-check. Pitfalls that other ports have already hit should not be avoided by luck this time.
- When "Differences found only outside the acceptance list" in `veriport thickness` is not 0, have the validator confirm that every one of them has been turned into a case.

After each merge, append an entry to `veriport/ledger.md` (the tool counts the iterations itself: every merge attempt is one): time, milestone, what was done, acceptance result, next step.

### When a milestone does not get further

The tool counts this, not you. Each call of the implementer for a milestone is a round. It brought progress when a check passed for the first time, fewer checks failed than ever before, the differences in a check at least halved, or a finding was closed that had not been closed before. Repairing A by breaking B and then the reverse is not progress. After several rounds without any, the call is refused, and the refusal says what to do:

1. **After 3:** have the triager find the cause first, then call the implementer with the cause, what was tried and why it failed, and one different approach.
2. **After 4:** cut the work down to a single failing check with its smallest input.
3. **After 5:** the tool marks the milestone `blocked`, frees its place and puts the question to the researcher. Leave it, and go on with everything that does not depend on it. Only the researcher's answer opens it again. In a shadow copy nobody is asked: that milestone is then compared with the reference software directly.

A refusal of the first two kinds comes once; the next call goes through, so do what it says before you call. `veriport branch` shows the count.

One call of a role agent also has a time limit (45 minutes unless the user chose otherwise). When it is over, the agent's tool calls are refused and it hands over what it has; its files are kept. Read the hand-off, and call the role again with the remaining work cut smaller and with what did not work. For long work, name the first piece to finish.

## 4. Performance

Performance work is done in two places; do not leave all of it to the end.

**Design comes first.** When drafting the contract, the spec-writer has already written `specs/performance.md` (which kernels are batched, how memory is laid out, which SIMD direction is used). The implementer writes to this structure from the first milestone on, even if each step is still naive code.

**Optimization follows the milestones.** When a milestone covers a hot kernel from the profile (for example seed search, extension), call `veriport:perf` to optimize that kernel once the milestone has passed; do not wait until all milestones are done: at that point the kernel's inputs and outputs have just been verified, the reference results are complete, and a breakage shows up immediately. After all milestones pass, call it once more to deal with whole-program issues (thread scaling, I/O, memory).

On every call to `veriport:perf`:

1. It first writes the diagnosis (`benchmarks/DIAGNOSIS.md`): which kernel the time goes to, whether the cause is memory-bound or compute-bound, and how existing fast implementations do it. If the diagnosis does not answer these three questions, send it back; do not let it go straight to the code.
2. It does one optimization at a time, each with a before/after comparison of the kernel benchmark and the hardware counters.
3. When it finishes, run `veriport submit` and `veriport crosscheck`: the code has changed, so the earlier results are void. Performance optimization is the easiest way to change results silently; do not skip this cross-check.
4. If the run time still misses the contract target, look at "which kernel the gap is in" in its handoff note. After two consecutive calls without a measurable gain the tool no longer lets the perf agent change the implementation: submit the problem and diagnosis with `veriport raise` for the researcher.
5. Once an evaluation meets the contract's limits for run time and memory, the optimization is over, and the tool refuses further changes by the perf agent. What else could be done becomes advice. Do not ask for more speed than the contract does.

When it proposes that the structure of a kernel needs refactoring, hand that refactoring to `veriport:implementer`, and return to the perf agent only after the refactoring passes the five verification layers.

## 5. After agreement: issues and advice

This process delivers an implementation that is byte-for-byte identical to the reference software. Whether the reference software itself is right, and whether to change it next, is for the researcher to decide; your job is to write down in full what they need in order to decide. Before producing the report:

1. **Issues in the reference software itself.** Call `veriport:triager` and have it follow the "Before the report" section of its role prompt to record in full the suspected bugs reproduced as is, the hard-coded assumptions, and the behavior that contradicts the documentation (`veriport issue new`); each entry has a symptom, evidence and impact.
2. **Performance evidence.** Confirm that the most recent `veriport bench` was run on the current code; if not, have `veriport:perf` rerun it.
3. **Advice.** Performance advice is written by `veriport:perf` at the end of each call; the rest is written by `veriport:triager` in the call above (`veriport advice new`).
4. Run `veriport issue list` and `veriport advice list` and confirm that every entry has evidence or a basis and that there is no "record not compliant" notice (in these two lists it is a line starting with "!" under the entry).
5. **Leave this run's inputs for the next one.** Run `veriport corpus export`: the probe inputs written this time and the diverging inputs reduced by the cross-check are stored in the probe library, so the next port of the same software (with a different model, or by a different person) can import them directly. The library holds only inputs, no answers and no implementation.

How an issue is handled, whether advice that changes results is adopted, whether a difference counts as "acceptable" or "reference defect", and which option is chosen in the decision queue can only be decided by the researcher, who records it themselves, on the Decisions page of the app or by running `veriport decide <id> --decision … --by <name>` in a terminal. After recording a decision they tell you to go on; read it with `veriport issue list`, `veriport advice list`, `veriport finding list` or `veriport report`. Neither you nor any agent may run this command, and do not set about changing the behavior of the reference software.

You cannot rule on the researcher's behalf either. When the user says "agreed" or "go with a" in the conversation, you may proceed accordingly, but the report still counts it as pending until they run `veriport decide`; do not let any role write "ruled by the researcher" in a record or fill in the researcher's name. When a pending decision blocks later work and the user is not present, continue with the default option stated in the queue and note in the ledger "default option taken, not ruled by the researcher".

## 6. Report

Run `veriport report`, tell the user the verdict, the metrics at the top of the report and "Reasons the contract is not met" exactly as given, and give the path to `validation/REPORT.md`. Do not describe "not met" as "mostly done".

`validation/REPORT.md` is written in the project's report language, so it may be in Chinese while everything the commands print is English. The section names quoted below are the English ones; a Chinese report has the same sections in the same order.

When stating the verdict, include the thickness of the acceptance list (the sentence "How much weight this verdict carries" at the top of the report): how many cases, how many checks, how many cross-check inputs, and how many differences were found only outside the acceptance list. The same "meets the contract" can rest on acceptance lists that differ several-fold.

When the verdict is "meets the contract, pending researcher review", make its meaning clear: the implementation agrees with the reference software, which is not the same as the results being correct. Then explain the last three sections of the report in a few lines:

- **"Issues in the reference software itself"**: how many in total, and how many await the researcher's decision; say one sentence about each one that affects scientific results.
- **"Performance evidence"**: how much faster or slower the implementation is than the reference software, and which stage most of the time goes to; how far it is behind existing faster implementations, and in which kernel. Say so when the measurement machine differs from the contract's target platform.
- **"Advice after reproduction"**: which items do not change results; which items change results and await the researcher's decision, with one sentence on the benefit and cost of each.

Finally tell the user how to make the decisions: on the Decisions page of the app, where everything below is listed with buttons, or in a terminal (for the worth gate's `veriport decide W --decision proceed|stop` see section 1): `veriport decide R0001 --decision keep|fix|upstream --by <name>` (issues in the reference software), `veriport decide A0001 --decision accept|decline --by <name>` (advice), `veriport decide F0001 --decision acceptable|reference-defect|bug --by <name>` (classification of a finding) and `veriport decide Q1 --decision <option> --by <name>` (pending decisions). List for the user, one by one, the findings the report shows as "Awaiting the researcher's ruling". After a "fix" decision, that spot no longer follows the reference software; the researcher has to supply new reference results, and then the work returns to the milestone loop.

## Stop conditions

Stop when any of the following occurs, and always generate the report before stopping:

- The report's verdict is "meets the contract, pending researcher review".
- `veriport worth` exits nonzero and shows "stop, awaiting the researcher's decision on whether to continue" or "decided not to rewrite": the profile judges the rewrite not recommended and the researcher has not decided to continue, or the researcher has decided not to rewrite.
- The iterations set by `budget.max_iterations` in `contract.yaml` are used up. The tool then refuses new implementation work and says so.
- All remaining work is waiting for rulings in `decisions/queue.md`.
- `veriport check` reports that locked files were changed. In that case do not try to repair anything; tell the user directly which files were changed.

## Rules

- Do not end the turn until a stop condition is met. Do not close with "Next I will ..." or "I will continue once the implementation is done ...": you may be running unattended, where the process exits as soon as the turn ends and nobody comes back to tell you to continue. Wait for a role agent to return before taking the next step; do not put it in the background and then end. When you really must stop, first write in the ledger which step you stopped at and what the next step is, then generate the report.
- The report's "Reasons the contract is not met" is the to-do list: work through it item by item until nothing more can be done. Within it, "These layers of the five-layer validation have no checks at all" with "holdout" among the layers it lists means the validator has not yet written the holdout cases and `validation/holdout-request.md`; have it write them. The data itself can only be placed on the evaluator by the researcher; once the request is written, note in the ledger that you are waiting for the researcher.
- When a tool call is rejected by a veriport hook, hand the work to the corresponding role as the message says; do not work around it another way (for example by writing the file with a shell command instead).
- Do not run `veriport relock`, `veriport evaluate` or `veriport keygen`, and do not add `--remote` or `--ssh` to `veriport submit`: these are the researcher's operations.
- When `veriport submit` is rejected by the evaluator, tell the user the reason exactly as given; do not try to work around it.
- Task descriptions for role agents must be self-contained: milestone id, relevant spec files, ids of the relevant findings. Do not relay the content of the holdout data to the implementer.
- Do not relay one implementation's approach, its code, or its agent's report to the agent of the other implementation. Cross-check findings may be passed on: those are facts the reference software has ruled on.
- When the tool marks a milestone `blocked`, write in the ledger where it is stuck and what was tried, keep going with other work that does not depend on it, and in the end reflect this truthfully in the report. You may also mark one `blocked` yourself when it clearly cannot be done now.
