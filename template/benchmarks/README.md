# benchmarks

性能的证据。由性能 Agent 维护。

- `benches/*.yaml`：基准的声明，由 `veriport bench` 运行。
- `runs/`：`veriport bench` 写下的记录（机器、代码指纹、每条基准的用时、峰值内存、硬件计数器、各阶段用时）。只能由这条命令写。
- `DIAGNOSIS.md`：诊断。时间花在哪几个内核、每个内核慢的原因属于哪一类（等内存、算得多、分支、分配、I/O、线程扩展）、已有的快速实现在这个内核上做了什么。每做完一项优化就更新。
- `kernels/<内核名>/`：单个内核的基准程序和它的输入。输入是从真实数据的运行中录下来的，附带录下来的输出用于校验；写明怎么录的。
- `data/`：只用于基准的大数据。

这里的数字是证据，不是验收：计入报告结论的用时和内存倍数由评估器在评估方的机器上测量。

## 基准怎么写

```yaml
benches:
  - id: whole-chr20              # 字母、数字、-、_、.
    title: 整个程序，chr20，200 万对 reads
    kernel: ""                   # 只测某个内核时写内核名；空表示整个程序
    input: benchmarks/data/chr20 # 相对项目根目录，不复制，直接使用
    run: "{bin} mem -t {threads} {input}/ref.fa {input}/r1.fq {input}/r2.fq > {out}/out.sam"
    threads: 1
    repeat: 5                    # 计入结果的次数，取最短的一次
    warmup: 1                    # 不计入结果的预热次数
    timeout: 600
    expect:                      # 校验输出。没有校验的基准，变快可能只是因为算错了
      - { path: out.sam, oracle: tests/oracle/chr20/out.sam, compare: exact }
    baselines:
      - name: bwa 0.7.19         # 契约里的参考软件
        reference: true
        run: "bwa mem -t {threads} {input}/ref.fa {input}/r1.fq {input}/r2.fq > {out}/out.sam"
      - name: bwa-mem2 2.2.1     # 已有的更快实现：性能 Agent 的对照，不计入验收
        run: "bwa-mem2 mem -t {threads} {input}/ref.fa {input}/r1.fq {input}/r2.fq > {out}/out.sam"
        repeat: 2                # 基线可以有自己的次数；很慢的基线设成 1 次、不预热
        warmup: 0
```

- 命令在项目根目录执行，可用 `{bin}`、`{root}`、`{input}`、`{out}`、`{threads}`。占位符替换进来时已经带了引号。
- 标准输出存为 `{out}/stdout.txt`，可以像普通输出文件一样校验。
- `expect` 的 `oracle` 留空时，与这次运行里参考软件基线的同名输出比。
- 实现用 `vendor/veriport-trace` 的 `stage.time(|| …)` 给各阶段计时后，`veriport bench` 会列出每个阶段占的比例。
- 硬件计数器：Linux 上用 `perf stat`（周期数、指令数、缓存和分支）；macOS 上只有指令数和周期数。

`veriport bench` 运行全部基准；`--bench <编号>` 只运行一条；`--no-baselines` 只测实现（基线很慢、只想看这次改动的效果时用）。同一台机器上一版代码的结果会自动拿来比较。
