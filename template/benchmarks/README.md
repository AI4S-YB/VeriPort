# benchmarks

Performance evidence. Maintained by the perf agent.

- `benches/*.yaml`: benchmark declarations, run by `veriport bench`.
- `runs/`: the records written by `veriport bench` (machine, code fingerprint, and for each benchmark the time, peak memory, hardware counters and per-stage times). May only be written by this command.
- `DIAGNOSIS.md`: the diagnosis. Which kernels the time is spent in, which category the reason each kernel is slow belongs to (waiting on memory, computing a lot, branches, allocation, I/O, thread scaling), and what the existing fast implementations did on this kernel. Update it after every optimization.
- `kernels/<kernel-name>/`: the benchmark program of a single kernel and its inputs. The inputs are recorded from runs on real data, with the recorded outputs attached for validation; state how they were recorded.
- `data/`: large data used only for benchmarks.

The numbers here are evidence, not acceptance: the time and memory ratios that count toward the report's verdict are measured by the evaluator on the evaluator's machine.

## How to write a benchmark

```yaml
benches:
  - id: whole-chr20              # letters, digits, -, _, .
    title: whole program, chr20, 2 million read pairs
    kernel: ""                   # when measuring only one kernel, write the kernel name; empty means the whole program
    input: benchmarks/data/chr20 # relative to the project root; not copied, used directly
    run: "{bin} mem -t {threads} {input}/ref.fa {input}/r1.fq {input}/r2.fq > {out}/out.sam"
    threads: 1
    repeat: 5                    # number of runs that count toward the result; the shortest one is taken
    warmup: 1                    # number of warm-up runs that do not count toward the result
    timeout: 600
    expect:                      # validate the output. A benchmark without validation may have got faster only because it computes the wrong thing
      - { path: out.sam, oracle: tests/oracle/chr20/out.sam, compare: exact }
    baselines:
      - name: bwa 0.7.19         # the reference software in the contract
        reference: true
        run: "bwa mem -t {threads} {input}/ref.fa {input}/r1.fq {input}/r2.fq > {out}/out.sam"
      - name: bwa-mem2 2.2.1     # an existing faster implementation: a comparison point for the perf agent, not counted toward acceptance
        run: "bwa-mem2 mem -t {threads} {input}/ref.fa {input}/r1.fq {input}/r2.fq > {out}/out.sam"
        repeat: 2                # a baseline can have its own run counts; set a very slow baseline to 1 run, no warm-up
        warmup: 0
```

- Commands are executed in the project root and may use `{bin}`, `{root}`, `{input}`, `{out}`, `{threads}`. The placeholders are already quoted when they are substituted in.
- Standard output is saved as `{out}/stdout.txt` and can be validated like an ordinary output file.
- When the `oracle` of `expect` is left empty, the comparison is with the output of the same name from the reference software baseline in this run.
- Once the implementation times each stage with `stage.time(|| …)` from `vendor/veriport-trace`, `veriport bench` lists the share each stage takes.
- Hardware counters: on Linux `perf stat` is used (cycles, instructions, cache and branches); on macOS there are only instructions and cycles.

`veriport bench` runs all benchmarks; `--bench <id>` runs only one; `--no-baselines` measures only the implementation (for when the baselines are slow and you only want to see the effect of this change). The results of the previous version of the code on the same machine are automatically used for comparison.
