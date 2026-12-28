# acceptance

The acceptance list, written by the validator; once sealed it is add-only, never changed. No test code is written here; it only declares "how to run, what to compare, what relations must hold",
and the evaluator (`veriport eval`, `veriport submit`) executes it.

## candidate.yaml: how to build and run the implementation (written once)

```yaml
sources: ["src/**", "Cargo.toml", "Cargo.lock", "vendor/**"]   # files that belong to the implementation; the code fingerprint covers only them
build: cargo build --release
unit: cargo test --release          # unit layer
bin: target/release/<binary-name>
```

## cases/*.yaml: verification cases (new files for each milestone)

```yaml
cases:
  - id: dev-small                   # letters, digits, hyphens, underscores
    milestone: M1
    input: tests/fixtures/dev-small # input directory; cases located under holdout/ belong to the holdout layer
    run: "{bin} --threads {threads} {input} {out}"
    threads: 1
    exit_code: 0                    # expected exit code, default 0; when the reference software exits with an error on this input, fill it in to match
    outputs:                        # differential layer: each output is compared with the reference results
      - path: stats.tsv             # relative to {out}
        oracle: tests/oracle/dev-small/stats.tsv
        compare: exact              # exact identical line by line | sorted order ignored | numeric numeric columns allowed an error
        tolerance: 0                # used only by numeric, relative error; the justification goes into decisions/
        ignore_prefixes: ["@PG"]    # lines that do not take part in the comparison
    stages: tests/oracle/dev-small/stages.json      # the reference software's stage counts, used to locate the first diverging stage
    reference_run: tests/oracle/dev-small/RUN.json  # the reference software's time and memory; see below for which cases to time
    properties:                     # property layer
      - deterministic               # repeated runs give identical results
      - thread-invariant            # a different thread count gives identical results
      - conserved                   # in every stage, records in = records out + dropped
    metamorphic:                    # metamorphic layer: relations the output must satisfy after the input is transformed
      - { transform: gzip-multimember, file: reads.fq.gz, expect: same }
      - { transform: shuffle-fastq, file: reads.fq.gz, expect: same }
      - { transform: duplicate, file: reads.fq.gz, expect: scaled, factor: 2, keys: [reads_in] }
```

Available transforms: `shuffle-fastq` (shuffles the FASTQ records), `shuffle-lines` (shuffles the data lines, keeping the leading `#`/`@` comment lines; the file must end with a newline, otherwise the last line gets glued to the next one),
`gzip-multimember` (content unchanged, split into several gzip members), `duplicate` (the content repeated once more).
The reference software has to satisfy every relation itself. Before sealing, VeriPort repeats the command in `reference_run` on the transformed input and refuses a relation that fails or cannot be tried. `gzip-multimember` is for software that reads gzip: on a plain text file it hands over a compressed one.
Relations: `same` (identical under each output's compare mode), `scaled` (the values on the lines listed in `keys` are multiplied by `factor`, the other lines unchanged).

`run` is executed through `sh -c`, so redirection and pipes can be used. The evaluator saves the implementation's standard output, standard error and exit code as
`{out}/stdout.txt`, `{out}/stderr.txt`, `{out}/exit_code.txt`; `veriport capture` does the same for the reference software.
For a tool that prints its results only to standard output, just compare `stdout.txt` in `outputs` like an ordinary file.
The exit code of `run` is the exit code of the last shell command: when several commands are written, save the program's exit code first and end with `exit $rc`.
The evaluator cannot assert "a certain file should not exist"; when that is needed, write the fact into a file in `run` and compare that.

Run time is compared over the cases that have `reference_run`. The implementation runs in a sandbox, so the cost of starting the sandbox is added to the captured time of the reference software; cases shorter than one second are run again on both sides, in turn, and the fastest run of each counts. Fill in `reference_run` for cases that process data: commands on empty input or with an error exit only compare how fast the programs start. At least one of them should run the dataset named under `performance` in the contract, or a part of it that keeps the reference software busy for several seconds. When all timed cases together take the reference software less than one second, run time is not judged and the contract is not met.

The comparator processes text line by line. Binary output (BAM etc.) is first converted to text in `run`, for example by appending a `samtools view`.

The cases of every milestone should cover the three layers differential, property and metamorphic, and include at least one holdout case. The report points out the layers that have no checks at all.
For holdout cases only the paths are written here: the input is `holdout/<dataset>`, the reference results are under `holdout/oracle/<case>/`, never inside the input directory. The data and the reference results are placed in the independent evaluation environment by the researcher.

## Independent scientific controls

Add `science` alongside `outputs` in a public case. Derive the expected values independently and cite the derivation, dataset or method. Keep reference results under `tests/oracle/` as captured. The following example assumes `delta.txt` is already declared in `outputs`.

```yaml
science:
  - id: treatment-effect
    output: delta.txt
    basis:
      file: references/upstream/README.md
      quote: "effect: treated minus control"
    source: "Treated minus control, 5 - 2 = 3 and 2 - 9 = -7"
    expected: ["up 3", "down -7"]
    tolerance: 0
    mutations: [negate, offset-one, scale-1000]
    issues: [R0001]        # recorded issues of the reference that this control exposes
    leaves_out: []         # recorded issues that no numeric control can show
```

`basis` quotes the passage of the original documentation or paper that defines the quantity. The file is under `references/`, and `veriport validate` looks the quote up in it (line breaks do not matter). Program source is refused, its comments included. Without `basis` nobody knows whether the expected values are right: the control is reported as "correctness unknown" and never counts as passed. `source` is the derivation. It must not cite `specs/`, `tests/oracle/` or `decisions/`: they follow the actual behavior of the reference software, errors included.

`validate` and `seal` compare the controls with the issues recorded by `veriport issue new`. When an issue of kind `bug` or `inconsistency` says that results are wrong, a control for that quantity has to fail the reference software. These are conflicts, and nothing is sealed:

- a control that names an issue under `issues` and is passed by the reference;
- a control that the reference passes while such an issue is neither exposed by any control nor listed under `leaves_out`;
- an `inconsistency` under `leaves_out` before the researcher has ruled on it (`veriport decide R0001`).

A port that reproduces the reference's error exactly fails the control as well. This does not count as a failed check. It waits for the researcher, who rules once, on the issue: after `keep` or `upstream` the check is listed as accepted and no longer stands in the way, after `fix` the port has to change. A port with any other wrong value fails as usual.

Use small fixtures under `tests/fixtures/`. Each output row contains a unique ID and one or more finite numbers separated by whitespace. Supply all rows, without a header. Row order is irrelevant. The default `check: values` uses an absolute tolerance (default zero). Differential filters and relative tolerances do not affect this check. For `check: handedness`, give four named noncoplanar points with three coordinates each. This checks orientation after matching IDs, allowing rotation and translation. Use `mutations: [negate, swap-columns]` for this case.

At least one mutation must be declared. The evaluator checks that the control passes, then separately negates every value, adds one, multiplies by 1000 or swaps the first two numeric columns, as requested. A mutation that escapes detection invalidates the rule. No production output is modified.

Run `veriport validate` before implementation. A reference failure appears under `reference_alerts` and returns a nonzero status. Check the derivation and preserve the discrepancy for review. Sealing retains this evidence. Candidate failures create findings. Setting `acceptance.require_science: true` requires at least one rule and passing candidate results for all declared rules at the final report gate. Always check source independence manually.

## probes/*.yaml: cross-check probes

The five verification layers can only see the behavior that the cases write down. Probes are for covering inputs outside the cases, and are executed by `veriport crosscheck`.
**Probes need no reference results**: the implementation is first compared with the shadow implementation (a second implementation written independently by another agent), and the reference software is run to adjudicate only for inputs on which they diverge;
when there is no shadow implementation, every input is compared with the reference software. So probes can be written in large numbers and cheaply.

```yaml
probes:
  - id: m1-mutated-reads            # mutation probe: starting from one fixture, randomly generates many inputs
    milestone: M1
    input: tests/fixtures/dev-small # data under holdout/ cannot be used
    run: "{bin} --threads {threads} {input} {out}"                    # same as a case's run
    reference: "references/upstream/tool {input}/reads.fq.gz > {out}/stats.tsv"   # executed in the project root; placeholders {input} {out}
    outputs:                        # which outputs to compare; when left empty, stdout.txt and exit_code.txt are compared
      - { path: stats.tsv, compare: exact }
      - { path: exit_code.txt }
    mutate:
      file: reads.fq.gz             # the file that is mutated; gzip is decompressed first and compressed back afterwards
      ops: [drop-lines, dup-lines, shuffle-lines, flip-case, truncate, blank-lines, crlf]
      record_lines: 4               # how many lines make one record, 4 for FASTQ; adding, dropping and shuffling do not split records
      max_records: 200              # sample this many records first, then mutate. Only with small inputs is the reference software's adjudication fast
      rounds: 3                     # each input gets 1 to 3 kinds of mutation stacked at random
    count: 200                      # how many inputs to generate
    timeout: 60                     # timeout for the implementation (seconds). One side timing out and the other not counts as a divergence
    reference_timeout: 30           # timeout for the reference software. A timeout is treated as no adjudication
    adjudicate: disagreement        # disagreement ask the reference software only on a divergence | always ask for every input | never do not ask

  - id: m3-readonly-output          # situation probe: no mutate, runs only once. Suited to file permissions, missing files, odd arguments
    milestone: M3
    input: tests/fixtures/dev-small
    run: |-
      cd {out} || exit 97
      : > stats.tsv && chmod 444 stats.tsv
      {bin} {input}/reads.fq.gz stats.tsv; rc=$?
      chmod 644 stats.tsv; exit $rc
    reference: |-
      cd {out} || exit 97
      : > stats.tsv && chmod 444 stats.tsv
      "$OLDPWD"/references/upstream/tool {input}/reads.fq.gz stats.tsv; rc=$?
      chmod 644 stats.tsv; exit $rc
```

Available mutations (all of them work line by line and do not understand the specific format): `drop-lines`, `dup-lines`, `shuffle-lines`, `truncate` (cuts off at an arbitrary byte),
`no-final-newline`, `blank-lines`, `crlf`, `flip-case` (swaps upper and lower case), `perturb-numbers` (replaces numeric columns with 0, negative numbers,
`1e3`, `nan`, the empty string, etc.), `swap-fields`, `drop-fields`. The same seed (`veriport crosscheck --seed`) generates the same inputs.

How to read the results:

| Situation | Recorded as |
|---|---|
| The implementation and the reference software disagree | A new "untriaged" finding is created, with `source` starting with `crosscheck:` |
| The two implementations disagree, and the reference software was not run or timed out | Same as above, with the title noting "no adjudication by the reference software": first run the reference software to confirm who is wrong |
| The shadow implementation and the reference software disagree, and the implementation is right | Only counted, not a finding of this project |

For each class of divergence only the first input is saved, automatically reduced to be as small as possible, and placed in `tests/regression/xc-<probe>-<n>/`.
The cross-check runs locally and is not signed: it is for discovering problems. Confirmed problems must be added as cases (`cases/`, with reference results) so that they enter the five verification layers.
Only `adjudicate: always` can discover "both implementations made the same mistake", at the cost of running the reference software once for every input.

Details to know when writing `run` and `reference` (they apply equally to a case's `run`):

- `{bin}`, `{input}` and `{out}` already carry single quotes when they are substituted in; write `{out}/x` directly and do not wrap another layer of quotes around it.
- `run` is executed in the sandbox, and its working directory is the project root where the implementation lives; `reference` is not in the sandbox, and its working directory is the project root.
- All sides use the same `{input}` and `{out}` paths in turn, and the input is copied afresh before every run. Copying does not preserve symlinks or permissions; a setup of that kind has to be created on the spot in the command, and restored to readable and writable before the command ends.
- `stdout.txt`, `stderr.txt` and `exit_code.txt` are written into `{out}` only after the command ends; on a timeout there is no `exit_code.txt`. The reference software's stage counts are written to `{out}/stages.json`, the implementation's are written outside `{out}`; exclude it when producing a directory listing.
- The comparison is line by line, and non-UTF-8 bytes are decoded leniently: a missing final newline or a CR at the end of a line cannot be seen. When a byte-for-byte comparison is needed, use `od` in the command to convert to hexadecimal text and compare that.
- A file that neither side generated is treated as identical. To confirm "not generated", write the fact into a status file in the command and compare that.
- In macOS's `/bin/sh`, a failed `: > file` redirection makes the whole script exit, and the commands after it that restore the setup are not executed; use `touch` to arrange the setup.

Probes cannot be modified once sealed. Before sealing, first run `veriport crosscheck --dry-run`: for the first input of each probe it runs only the reference command,
lists the exit code, the time and whether each declared output was generated, and creates no records. A wrongly written reference command (wrong path, output not written to `{out}`) can be seen right here.
Add `--count N` to sample the first N inputs of each probe and report on how many of them the reference software timed out: a probe with many timeouts can only rely on the two implementations being compared with each other, and without a shadow implementation it runs for nothing.
The dry run does not execute `run`; typos in `run` are only exposed once there is an implementation, so check it line by line against `reference` when writing it.

A single file written in one run of a probe cannot exceed `max_output_mb` (default 256, 0 means unlimited); when it does, the process is terminated by the system, which counts as an outcome in the same way as a timeout.
The mutated inputs will contain extremely large numbers, on which the reference software or the implementation may keep writing without stopping; without this limit, a single cross-check could fill the disk.

## Probe library: inputs left behind by other ports

When the same reference software has been ported more than once, the probe inputs written each time and the diverging inputs reduced by the cross-check are just as useful the next time:
a rewrite with a different model will most likely go wrong in the same places. `veriport corpus` stores these inputs outside the project (by default `~/.config/veriport/corpus/`,
which the environment variable `VERIPORT_CORPUS` can point elsewhere), filed under the name of the reference software in the contract.

```
veriport corpus status    # what is in the library, which can be imported, and which of this project's are not yet in the library
veriport corpus import    # import, generating probes/corpus-<time>.yaml and tests/fixtures/corpus/<fingerprint>/
veriport corpus export    # store this project's probe inputs and diverging inputs in the library
```

- **The library holds only inputs: no answers, and no way of running them.** The answers are given on the spot by the importing side's own reference software (imported probes are always `adjudicate: always`),
  so what is in the library does not need to be trusted, and a reference software version that does not match only means the inputs are less well targeted.
- **The way of running is borrowed from a local probe.** Besides the data files, each project's input directory also holds its own auxiliary files, so an import does not copy whole directories:
  it picks a probe in this project that has `mutate` and a reference command as the template, copies the template's input directory, and replaces only the files of the same name in it with the ones from the library.
  `--like <probe-id>` specifies the template, and `--map name-in-library=name-in-this-project` handles the case of differing file names.
- Entries with mutations generate two probes: `corpus-<fingerprint>-base` runs that input as it is, and `corpus-<fingerprint>` goes on mutating on top of it.
- What is imported is acceptance evidence: first `veriport crosscheck --dry-run`, then before sealing reduce `count` for, or delete, the ones on which the reference software times out, then `veriport seal`.
- Holdout data never enters the library: probes are not allowed to use holdout data, and the diverging inputs all come from the local cross-check.
