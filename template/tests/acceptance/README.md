# acceptance

验证清单，由验证 Agent 编写，封存后只增不改。这里不写测试代码，只声明“怎么运行、比什么、应当满足什么关系”，
由评估器（`veriport eval`、`veriport submit`）执行。

## candidate.yaml：怎么构建和运行实现（写一次）

```yaml
sources: ["src/**", "Cargo.toml", "Cargo.lock", "vendor/**"]   # 属于实现的文件，代码指纹只算它们
build: cargo build --release
unit: cargo test --release          # 单元层
bin: target/release/<程序名>
```

## cases/*.yaml：验证用例（每个里程碑新增文件）

```yaml
cases:
  - id: dev-small                   # 字母、数字、连字符、下划线
    milestone: M1
    input: tests/fixtures/dev-small # 输入目录；位于 holdout/ 下的用例属于留出层
    run: "{bin} --threads {threads} {input} {out}"
    threads: 1
    exit_code: 0                    # 期望的退出码，默认 0；参考软件在这份输入上报错退出时照它填
    outputs:                        # 差分层：每个输出与参考结果比较
      - path: stats.tsv             # 相对 {out}
        oracle: tests/oracle/dev-small/stats.tsv
        compare: exact              # exact 逐行一致 | sorted 不计顺序 | numeric 数值列允许误差
        tolerance: 0                # 仅 numeric 使用，相对误差；理由写进 decisions/
        ignore_prefixes: ["@PG"]    # 不参与比较的行
    stages: tests/oracle/dev-small/stages.json      # 参考软件的阶段计数，用来定位首个分歧阶段
    reference_run: tests/oracle/dev-small/RUN.json  # 参考软件的用时和内存
    properties:                     # 属性层
      - deterministic               # 重复运行结果一致
      - thread-invariant            # 换线程数结果一致
      - conserved                   # 各阶段记录数守恒
    metamorphic:                    # 变形层：输入做变换后，输出应满足的关系
      - { transform: gzip-multimember, file: reads.fq.gz, expect: same }
      - { transform: shuffle-fastq, file: reads.fq.gz, expect: same }
      - { transform: duplicate, file: reads.fq.gz, expect: scaled, factor: 2, keys: [reads_in] }
```

可用的变换：`shuffle-fastq`（打乱 FASTQ 记录）、`shuffle-lines`（打乱数据行，保留开头的 `#`/`@` 注释行；文件要以换行符结尾，否则最后一行会和下一行粘在一起）、
`gzip-multimember`（内容不变，拆成多个 gzip 压缩块）、`duplicate`（内容重复一遍）。
关系：`same`（按各输出的比较方式一致）、`scaled`（`keys` 列出的行数值乘以 `factor`，其余行不变）。

`run` 经 `sh -c` 执行，可以用重定向和管道。评估器把实现的标准输出、标准错误和退出码存为
`{out}/stdout.txt`、`{out}/stderr.txt`、`{out}/exit_code.txt`；`veriport capture` 对参考软件做同样的事。
结果只打印在标准输出的工具，在 `outputs` 里像普通文件一样比对 `stdout.txt` 即可。
`run` 的退出码是最后一条 shell 命令的退出码：写了多条命令时，先保存程序的退出码，最后 `exit $rc`。
评估器不能断言“某个文件不应存在”，需要时在 `run` 里把事实写成一个文件再比对。

比对器按行处理文本。二进制输出（BAM 等）在 `run` 里先转成文本，例如接一条 `samtools view`。

每个里程碑的用例都应当覆盖差分、属性、变形三层，并至少有一个留出用例。报告会指出没有任何检查的层次。
留出用例只在这里写路径；数据和参考结果由研究者放在独立评估环境里。

## probes/*.yaml：交叉检验的探测

五层验证只能看见用例写到的行为。探测用来覆盖用例之外的输入，由 `veriport crosscheck` 执行。
**探测不需要参考结果**：实现先与对照实现（另一个 Agent 独立写的第二份实现）比，只有出现分歧的输入才运行参考软件裁决；
没有对照实现时，每份输入都与参考软件比。所以探测可以写得很多、很便宜。

```yaml
probes:
  - id: m1-mutated-reads            # 变异探测：从一份夹具出发，随机生成许多份输入
    milestone: M1
    input: tests/fixtures/dev-small # 不能用 holdout/ 下的数据
    run: "{bin} --threads {threads} {input} {out}"                    # 与用例的 run 相同
    reference: "references/upstream/tool {input}/reads.fq.gz > {out}/stats.tsv"   # 在项目根目录执行，占位符 {input} {out}
    outputs:                        # 比对哪些输出；留空时比对 stdout.txt 和 exit_code.txt
      - { path: stats.tsv, compare: exact }
      - { path: exit_code.txt }
    mutate:
      file: reads.fq.gz             # 被变异的文件，gzip 会先解压再压回去
      ops: [drop-lines, dup-lines, shuffle-lines, flip-case, truncate, blank-lines, crlf]
      record_lines: 4               # 几行算一条记录，FASTQ 是 4；增删和打乱不拆开记录
      max_records: 200              # 先抽这么多条再变异。输入小，参考软件裁决才快
      rounds: 3                     # 每份输入随机叠加 1 到 3 种变异
    count: 200                      # 生成几份输入
    timeout: 60                     # 实现的超时（秒）。一方超时、另一方没有，算分歧
    reference_timeout: 30           # 参考软件的超时。超时视为没有裁决
    adjudicate: disagreement        # disagreement 有分歧才问参考软件 | always 每份都问 | never 不问

  - id: m3-readonly-output          # 情形探测：没有 mutate，只运行一次。适合文件权限、缺失文件、奇怪的参数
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

可用的变异（都按行处理，不理解具体格式）：`drop-lines`、`dup-lines`、`shuffle-lines`、`truncate`（在任意字节处截断）、
`no-final-newline`、`blank-lines`、`crlf`、`flip-case`（大小写互换）、`perturb-numbers`（把数值列换成 0、负数、
`1e3`、`nan`、空串等）、`swap-fields`、`drop-fields`。同一个种子（`veriport crosscheck --seed`）生成同样的输入。

结果怎么读：

| 情况 | 记为 |
|---|---|
| 实现与参考软件不一致 | 新建一条“未分类”的发现，`source` 以 `crosscheck:` 开头 |
| 两份实现不一致，参考软件没有运行或超时 | 同上，标题注明“没有裁决”：先运行参考软件确认是谁错 |
| 对照实现与参考软件不一致，实现是对的 | 只计数，不算本项目的发现 |

每一类分歧只保存第一份输入，自动缩减到尽量小，放在 `tests/regression/xc-<探测>-<序号>/`。
交叉检验在本地运行、不签名：它用来发现问题。查实的问题要补成用例（`cases/`，带参考结果），进入五层验证。
`adjudicate: always` 才能发现“两份实现犯了同一个错”，代价是每份输入都运行一次参考软件。

写 `run` 和 `reference` 时要知道的细节（用例的 `run` 同样适用）：

- `{bin}`、`{input}`、`{out}` 替换进来时已经带了单引号，直接写 `{out}/x`，不要再套一层引号。
- `run` 在沙箱里执行，工作目录是实现所在的项目根目录；`reference` 不在沙箱里，工作目录是项目根目录。
- 各方依次使用同一个 `{input}` 和 `{out}` 路径，每次运行前输入都重新复制一份。复制不保留符号链接和权限，这类现场要在命令里现造，并在命令结束前恢复成可读可写。
- `stdout.txt`、`stderr.txt`、`exit_code.txt` 在命令结束后才写进 `{out}`；超时时没有 `exit_code.txt`。参考软件的阶段计数写在 `{out}/stages.json`，实现的写在 `{out}` 之外，列目录清单时要排除它。
- 比对按行进行，非 UTF-8 字节宽松解码：末尾少一个换行符、行尾的 CR 看不出来。需要逐字节比对时，在命令里用 `od` 转成十六进制文本再比。
- 双方都没有生成的文件视为一致。要确认“没有生成”，在命令里把事实写进一个状态文件再比对。
- macOS 的 `/bin/sh` 里，`: > 文件` 重定向失败会让整个脚本退出，后面恢复现场的命令不会执行；布置现场用 `touch`。

探测封存后不能修改。封存之前先运行 `veriport crosscheck --dry-run`：它对每个探测的第一份输入只运行参考命令，
列出退出码、用时和每个声明的输出有没有生成，不建记录。参考命令写错（路径不对、输出没写到 `{out}`）在这里就能看出来。
加 `--count N` 对每个探测的前 N 份输入抽样，报告参考软件超时了几份：超时多的探测只能靠两份实现互相比，没有对照实现时等于白跑。
试跑不执行 `run`，`run` 里的笔误要等有了实现才会暴露，写的时候对照 `reference` 逐行核对。

一个探测一次运行里写出的单个文件不能超过 `max_output_mb`（默认 256，0 表示不限），超过时进程被系统终止，和超时一样算一种结果。
变异出来的输入里会有极大的数，参考软件或实现在上面可能不停地写；没有这个上限，一次交叉检验就能把磁盘写满。

## 探测库：别的移植留下的输入

同一个参考软件被移植过不止一次时，每一次写的探测输入和交叉检验缩减出的分歧输入，对下一次同样有用：
换一个模型重写，多半会在同样的地方出错。`veriport corpus` 把这些输入存在项目之外（默认 `~/.config/veriport/corpus/`，
可用环境变量 `VERIPORT_CORPUS` 指到别处），按契约里参考软件的名字归档。

```
veriport corpus status    # 库里有什么、哪些可以导入、本项目有哪些还没有入库
veriport corpus import    # 导入，生成 probes/corpus-<时间>.yaml 和 tests/fixtures/corpus/<指纹>/
veriport corpus export    # 把本项目的探测输入和分歧输入存进库
```

- **库里只有输入，没有答案，也没有运行方式。** 答案由导入方自己的参考软件现场给出（导入的探测一律 `adjudicate: always`），
  所以库里的东西不需要被信任，参考软件的版本对不上也只是输入不那么对症。
- **运行方式套用本地的探测。** 各个项目的输入目录里除了数据文件还有各自的辅助文件，所以导入不整目录照搬：
  它挑一个本项目里带 `mutate`、有参考命令的探测当模板，复制模板的输入目录，只把其中同名的文件换成库里的。
  `--like <探测编号>` 指定模板，`--map 库里的名字=本项目里的名字` 处理文件名不同的情况。
- 带变异的条目生成两个探测：`corpus-<指纹>-base` 原样运行那份输入，`corpus-<指纹>` 在它上面继续变异。
- 导入的是验收证据：先 `veriport crosscheck --dry-run`，参考软件超时的在封存前改小 `count` 或删掉，然后 `veriport seal`。
- 留出数据不会进库：探测不允许用留出数据，分歧输入也都来自本地的交叉检验。
