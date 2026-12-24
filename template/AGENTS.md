# AGENTS.md

本仓库用 veriport 工作流把一个已有的科学计算软件（下称“参考软件”）重写为 Rust。
任何 Agent 进入本仓库都必须先读完本文件。

## 目标

完成的定义写在 `veriport/contract.yaml`，不是“所有测试通过”，更不是 Agent 自己认为完成。
唯一的完成证据是 `validation/REPORT.md` 中的数字。

这些数字不由任何 Agent 填写。它们来自评估器：一个确定性的程序，按验证清单构建并运行 Rust 实现，
在五个层次上与参考结果核对。算数的那一次评估在独立评估环境里进行（沙箱里，或另一台服务器上），
结果带签名；留出数据只存在于那里。

## 目录

| 路径 | 内容 | 谁可以写 |
|---|---|---|
| `veriport/contract.yaml` | 契约：范围、输出、容差、数据集、验收阈值 | 批准前：规格 Agent；批准后：仅研究者 |
| `veriport/milestones.yaml` | 里程碑阶梯 | 同上 |
| `veriport/profile.md` | 参考软件画像 | 画像 Agent |
| `veriport/evaluator.yaml` | 独立评估环境的地址和受信任的公钥 | 仅研究者 |
| `veriport/state.json` | 各里程碑当前状态 | 主会话 |
| `veriport/ledger.md` | 进度账本，只追加 | 主会话 |
| `veriport/events.jsonl` | 事件日志，供时间线回看 | **只能由 veriport 命令和 hook 追加** |
| `specs/` | 算法与格式的规格说明；`specs/performance.md` 是性能设计（哪些内核按批处理、内存怎么排布、SIMD 的方向），实现从第一版起就照它的结构写 | 规格 Agent |
| `decisions/` | 设计决策记录；`queue.md` 为待研究者裁决事项；`reference/` 为参考软件自身的问题（`veriport issue new`）；`advice/` 为复现之后的建议（`veriport advice new`）；`rulings.json` 为研究者的决定（只能由研究者运行 `veriport decide`） | 所有 Agent 可追加 |
| `references/` | 参考软件源码、论文 | 画像 Agent |
| `src/`、`Cargo.toml`、`tests/unit/` | Rust 实现及其自测 | 实现 Agent、性能 Agent |
| `vendor/veriport-trace/` | 阶段计数库，实现必须使用 | 不可修改 |
| `tests/fixtures/` | 开发用输入数据，封存后不可改 | 验证 Agent |
| `tests/oracle/` | 参考软件的真实输出 | **只能由 `veriport capture` 产生** |
| `tests/acceptance/` | 验证清单：怎么运行、比什么、应满足什么关系；`probes/` 是交叉检验的探测 | 验证 Agent，只增不改 |
| `tests/regression/` | 每个发现的最小复现；`xc-*` 由交叉检验自动保存 | 验证 Agent、分类 Agent |
| `holdout/` | 留出数据及其参考输出。使用独立评估环境时，数据只放在评估方，这里是空的 | 研究者；实现 Agent 不可读 |
| `validation/findings/` | 发现记录 | 评估器自动建档；验证 Agent、分类 Agent 补充 |
| `validation/attestations/` | 评估证明，报告只采信这里的数字 | **只能由评估器产生** |
| `validation/crosscheck/` | 交叉检验的记录 | **只能由 `veriport crosscheck` 产生** |
| `benchmarks/` | 性能证据：基准的声明（`benches/`）、`veriport bench` 的记录（`runs/`，只能由命令写）、诊断、单个内核的基准 | 性能 Agent |

## 硬性规则

1. **参考结果不得手写。** `tests/oracle/` 和 `holdout/` 中的期望输出必须来自 `veriport capture` 真实运行参考软件。
2. **验收标准只增不改。** 已封存的文件被修改或删除，`veriport check` 会失败，报告结论直接为“不可发布”。
3. **实现与验证分离。** 写实现的 Agent 不得修改 `specs/`、`tests/acceptance/`、`validation/`，不得读取 `holdout/`。
4. **差异必须分类。** 任何与参考结果的不一致都要在 `validation/findings/` 建档。说不清原因的归为 `untriaged`，不得归为 `acceptable`。
5. **“可接受的差异”需要证据，裁决人由工具核对。** 只有两种来源：参考软件自身两次运行不一致（`decided_by: auto`，证据指向 `tests/oracle/` 下两次运行的输出），或研究者本人运行 `veriport decide <编号>` 记下的决定。“参考实现的缺陷”只认后一种。记录文件里的 `decided_by` 写谁的名字都不算，没有决定的按未分类计；任何 Agent 都不能运行 `veriport decide`，也不能读写 `decisions/rulings.json`。
6. **每个阶段都要计数。** 实现用 `vendor/veriport-trace` 报告每个处理阶段读进、输出和按原因丢弃的记录数。评估器检查这些数字是否守恒，并与参考软件逐阶段核对，报告第一个出现分歧的阶段。排查问题从那个阶段开始，不要从最终输出往回猜。
7. **留下决策记录。** 放弃某个方案、保留某段看似冗余的代码、兼容参考软件的特殊行为，都要在 `decisions/` 写明原因。
8. **度量结果不得手写。** 一致率、用时、内存只能来自 `veriport eval` 和 `veriport submit`。不要编辑 `validation/attestations/`，不要运行 `veriport evaluate`、`veriport keygen`，不要碰评估方的密钥和目录。
9. **改了代码就要重新评估。** 评估证明绑定代码的指纹，代码一变，旧结果自动作废。
10. **先问值不值得重写。** 值得重写的是效率低的，或者没人维护的。画像 Agent 记下事实（`veriport worth set`），结论由工具推出；“不建议重写”时契约批准不了，流程停下，只有研究者本人运行 `veriport decide W --decision proceed` 才继续。不要为了过关改写事实。
11. **清单的厚度由工具数。** 用例、检查项、探测、交叉检验的输入各有多少，五层验证之外才发现的差异有几条，都由 `veriport thickness` 从已封存的文件和评估记录里数出来，写在报告的结论旁边。契约可以规定下限（`acceptance.thickness`），随契约锁定。
12. **两份实现互不相看。** 交叉检验靠的是第二份独立写成的实现。在对照副本（有 `veriport/shadow.json` 的目录）里工作的 Agent 不得读取原项目的 `src/`，反过来也一样。

## 常用命令

```
veriport status          # 里程碑、五层验证和发现的汇总
veriport log             # 事件日志：谁在什么时候做了什么
veriport capture         # 运行参考软件并保存输出，作为参考结果
veriport eval            # 就地运行五层验证：给开发循环用，结果不签名
veriport submit          # 提交给独立评估环境：留出数据在那里运行，结果带签名
veriport shadow <目录>   # 为对照实现建立工作副本；已存在时同步验收证据的增补
veriport crosscheck      # 交叉检验：清单之外的输入上与对照实现（--peer）或参考软件互相比
veriport worth           # 值不值得重写：第一道关口的评估和状态（画像 Agent 用 worth set 记录）
veriport thickness       # 验收清单有多厚；--against <另一个项目> 并排比较
veriport corpus status   # 探测库：别的移植在同一个参考软件上积累的输入，哪些可以导入
veriport corpus import   # 导入这些输入，生成新的探测（验证 Agent 运行，之后试跑、封存）
veriport corpus export   # 把本项目的探测输入和分歧输入存进探测库
veriport finding new     # 新建一条发现记录
veriport seal            # 封存新增的参考结果、输入数据和验证清单
veriport check           # 校验封存内容未被改动
veriport report          # 生成 validation/REPORT.md
```

`veriport approve` 只在契约首次批准时运行一次。`veriport relock` 只能由研究者运行。
