# Reference software profile

Filled in by the profiler before the contract is drafted. Every item must come from actually doing it; do not write from memory.

## Basic information

- Name, version, commit:
- Source code location:
- License and porting obligations:
- Language and code size (number of files, number of lines):

## Value of the rewrite

What is worth rewriting is software that is inefficient, or that nobody maintains. A tool that is continuously maintained and already performs very well, or that already has a maintained faster implementation, does not need to be rewritten.
This is the worth gate, the first gate of the workflow; pass it before doing the rest of the profile. Every item must have a source (repository page, release notes, your own measurements).

| Aspect | Facts | Source |
|---|---|---|
| Latest release / latest commit | | |
| Open issues and PRs, and whether anyone has responded recently | | |
| Language and runtime environment (whether it depends on versions or libraries that are no longer maintained) | | |
| Whether it can be built and installed directly on a current system | | |
| Efficiency: whether it is single-threaded, whether it is interpreted, whether memory grows linearly with the input | | |
| Whether there is a faster implementation that is already being maintained (if so, why rewrite anyway) | | |

After filling this in, hand the facts to the tool, which derives the conclusion (do not write "worth rewriting" yourself):

```
veriport worth set --maintenance active|stale|abandoned --maintenance-evidence "…" \
                   --efficiency low|adequate|high --efficiency-evidence "…" [--alternative "name: source"]
```

Output of `veriport worth` (conclusion and gate status):

## Build and run

- Build command (verified on this machine):
- Typical run command:
- Resources needed to run (memory, disk, time):

## Inputs and outputs

| File | Direction | Format | Description |
|---|---|---|---|

## Definitions: documentation versus code

One row for every computed output column or statistic. Quote the documentation word for word (README, manual, paper, usage text) and name the file, copy the formula from the code, then compare direction and sign, numerator and denominator, divisor (n or n-1), units, scaling, logarithm base and pseudocounts. Work out one row of real output by hand from the documented definition. Every "no" has a record made with `veriport issue new`. Write "not documented" where nothing defines the quantity: its correctness is then unknown, not confirmed.

| Quantity | Documentation says (quote, file) | Code computes (file and line) | By hand from the documentation / actual output | Agree (yes, or no with the issue ID) |
|---|---|---|---|---|

## Command-line options

The complete list, as the denominator for coverage. Mark which ones affect results and which only affect performance or logging.

| Option | Default | Affects results | Description |
|---|---|---|---|

## Nondeterminism probe

Run the same input with at least the following combinations, compare output file by output file, write the results here, and store the raw output in `tests/oracle/_determinism/`.

| Comparison | Outputs that agree | Outputs that disagree, and the fields |
|---|---|---|
| Same options, run twice | | |
| Thread count 1 versus N | | |
| Different random seeds (if applicable) | | |

Which options need to be pinned for the results to be reproducible:

## Internal stages

Which stages the processing flow is divided into, what the intermediate state of each stage is, and where in the source code it can be exported.

| Stage | Source code location | Exportable intermediate state |
|---|---|---|

## Performance profile

Measurement conditions: machine, instruction set, thread count, dataset, full command.

| Stage or kernel | Share of total time | Waiting on memory or computing a lot (the counters this is based on) |
|---|---|---|

Existing faster implementations:

| Name and version | How much faster (source) | What it did on which kernel | Whether the output agrees with the reference software | License |
|---|---|---|---|---|

## Known special behaviors

Historical compatibility behaviors, known bugs and undefined behavior mentioned in the documentation, issues or source code comments.
