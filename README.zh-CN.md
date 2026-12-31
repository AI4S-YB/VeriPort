<div align="center">

# VeriPort

**让人人在用、却没人维护的科学工具重获新生。**

一句话进去，一份 Rust 重写出来；<br/>
它对照原软件的真实输出，由写代码的 Agent 够不着的评估方来核对。

[![License: MIT](https://img.shields.io/badge/license-MIT-2563eb.svg)](LICENSE)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-b7410e.svg)](rust-toolchain.toml)
[![Claude Code plugin](https://img.shields.io/badge/Claude%20Code-plugin-6b4fbb.svg)](.claude-plugin/plugin.json)
[![Status: early](https://img.shields.io/badge/status-early-9a6700.svg)](#现状)

[English](README.md) · **简体中文** · [引用 VeriPort](#引用)

</div>

```
/veriport:port 用 Rust 重写 calculate_map_resolution.sh
```

![角色和一次运行的时间线](docs/zh/cast.png)

## 为什么做这个

每个实验室都依赖着一些已经没人维护的工具：2014 年论文附带的 awk 脚本，作者早已离开的 Perl 流程，现在编译不过的 Java 小工具。它们仍然出现在新论文的方法部分；它们慢，在新系统上会出问题，却没人敢动，因为没人说得清改了之后结果会变成什么。

VeriPort 是为这些工具做的。它不是用来重写 BWA、STAR 这类仍在积极维护、本身已经很快的成熟软件：那样的重写只增加风险，不增加价值，流程的第一道关口会把它拦下（见[第一道关口](#第一道关口值不值得重写)）。

让编程 Agent 把一个生信工具移植到 Rust，一个下午就够了。移植之后算出来的科学结果还是不是原来那个，是另一个问题；测试是 Agent 自己写的时候，“测试全过”回答不了它。

VeriPort 来自[一篇关于 AI 辅助 Rust 开发生信软件的 Perspective](https://doi.org/10.48130/gcomm-0026-0018)，文章总结了这类移植出错的三种方式。这里对每一种给出的是机制，而不是写给模型的一句叮嘱：

| 失败模式 | 表现 | VeriPort 的做法 |
|---|---|---|
| **层级误判** | 解析器改了五遍，问题其实出在 gzip 读取 | 每个阶段报告读进、输出、丢弃了多少条记录，评估器直接指出**首个分歧阶段** |
| **语义漂移** | 更快的版本悄悄改了取整方式或对输入顺序的依赖 | 对照参考软件真实输出的五层验证，加上对没人写过测试的输入做交叉检验 |
| **目标替代** | “让测试通过”变成了目标本身 | 写代码的 Agent 改不了验收清单，看不到留出数据，也填不了报告里的数字 |

## 流程

```mermaid
flowchart LR
    R(["一句话"]) --> P["画像<br/>摸清参考软件"]
    P --> W{"值得<br/>重写吗？"}
    W -- "不建议" --> H1[["研究者决定"]]
    W -- "值得" --> C["契约与里程碑<br/>批准后锁定"]
    C --> V
    subgraph M ["每个里程碑，几个同时进行"]
        direction LR
        V["验证 Agent<br/>验收清单"] --> I["实现 Agent<br/>在自己的 git 分支上"]
        I --> RV["审查 Agent<br/>满足需求吗？"]
        RV -. "不满足，最多 2 轮" .-> I
        RV --> MG["合并<br/>全部检查通过才放行"]
        MG --> E["独立评估方<br/>五层验证，带签名"]
        E --> T["分类 Agent<br/>给每条差异定性"]
        T -. "bug" .-> I
    end
    T --> X["交叉检验<br/>清单之外的输入"]
    X --> F["性能<br/>先诊断，再优化"]
    F --> REP["报告"]
    REP --> H2[["研究者决定"]]
```

**里程碑并行推进。** 每个里程碑写明它依赖哪几个；互不依赖的同时做，默认 2 个，可以设得更多，各在自己的 git worktree 里。审查 Agent 只回答“满足需求没有”，每个里程碑最多两轮。之后由工具一个一个合并：先把已合并的代码带进分支，在合起来的代码上跑完全部检查，都通过才改动项目。

让这个循环不走样的是四件事：

- **角色权限是强制的。** 每次工具调用都先过 hook。实现 Agent 碰不了规格和验收清单，验证 Agent 碰不了实现，谁也不能手写参考结果。
- **哈希锁。** 契约一经批准，它和所有验收证据只增不改。有文件被改动，结论直接变成“不可发布”。
- **独立的评估方。** 算数的那次评估在沙箱目录或另一台服务器上进行，留出数据从不出现在开发机上；它返回一份带签名的评估证明，绑定被评估的那一版代码。
- **只有人能做的决定。** `veriport decide` 对所有 Agent 都拒绝执行；Agent 写在文件里的“决定”不算数，并且会在报告里被点名。

## 第一道关口：值不值得重写

起草契约之前，画像 Agent 先记下参考软件的三件事实，每件都带出处：维护状况、效率，以及是否已经有在维护、更快、输出一致的现成实现。结论由工具按这些事实推出，Agent 不能自己填。

| 事实 | 结论 |
|---|---|
| 效率低，而且没人维护 | 值得重写 |
| 效率低，或者没人维护 | 可以重写 |
| 在持续维护，效率够用或已经很高 | 不建议重写 |
| 已经有在维护的更快实现 | 不建议重写 |

结论是“不建议重写”时流程停下：契约批准不了，后面的实现不会开始。只有研究者本人能改变这一点：在界面的“决定”页点“仍然重写”，或运行 `veriport decide W --decision proceed --by 姓名`。

## 角色

八个角色 Agent、一个监督者，以及两个永远不是 Agent 的角色。桌面界面给每个角色一个形象，一眼能看出一次运行里谁做了什么。

| 角色 | 做什么 | 不能做什么 |
|---|---|---|
| **监督者** | 调度角色、推进里程碑、记账本 | 写代码、写验收检查 |
| **画像 Agent** | 构建并运行参考软件；记录值不值得重写 | 起草契约 |
| **规格 Agent** | 契约、规格、里程碑 | 判断值不值得重写 |
| **实现 Agent** | 写 Rust 实现 | 看留出数据，改规格和检查 |
| **验证 Agent** | 用 YAML 声明检查什么；采集参考结果 | 改实现 |
| **独立审计员** | 检查实现有没有依赖测试环境，核对验收证据，提出复测方法 | 改文件、执行命令、查看留出数据、代替研究者裁决 |
| **审查 Agent** | 检查里程碑的分支是否满足需求，最多两轮 | 改任何文件，提需求里没写的要求 |
| **分类 Agent** | 给每条差异定性；记录参考软件自身的问题 | 替研究者记下裁决 |
| **性能 Agent** | 先诊断，再带着证据一次优化一项 | 未经裁决改变结果 |
| **评估方** | 构建、运行、比对、签名 | （一个确定性的程序，不是模型） |
| **研究者** | 批准、裁决、决定下一步 | （你） |

### 高通过率下的风险怎么发现

即使 488 项检查里有 486 项通过，程序也可能靠查找测试目录来拼出预期的报错。正式运行 Pi 时，实现、验证或性能 Agent 每次交回工作，监督者都会派独立审计员复核当前工作树。时间线会显示证据、可能的影响和复测方法。技术问题交给对应角色处理，涉及原版软件科学行为的分歧留给研究者决定。

在项目或里程碑分支运行 `veriport supervise` 可查看当前风险，加 `--json` 可供脚本读取。此命令只做本地检查，不调用模型。合并和提交独立评估时，系统会拦截 Rust 实现中能明确识别的测试路径依赖。动态生成的路径可能漏检，仍要在干净目录复测。详见[独立审计](docs/guide.zh-CN.md#独立审计)。

## 五层验证

验证 Agent 不写测试代码，只声明要检查什么；执行的是评估器。

| 层次 | 回答的问题 |
|---|---|
| **单元** | 函数是否符合预期？ |
| **差分** | 是否复现参考软件的输出和各阶段的记录数？ |
| **属性** | 是否确定、与线程数无关、每个阶段记录数守恒？ |
| **变形** | 输入被打乱、拆成多个 gzip 块或重复一遍之后，输出是否按预期变化？ |
| **留出数据** | 能否泛化到开发中没见过的数据？ |

任何一层没有检查，本身就是未达标的原因。每一项未通过的检查自动建成一条“未分类”的发现记录。

**第六层可选的科学检验**用独立推导的数值或四个空间标志点的手性，同时检查参考软件和移植版。用例中声明 `science` 后，`veriport validate` 就能在移植前检查旧软件。`acceptance.require_science` 默认开启，只有你能批准关掉它的契约；开启时要求至少一项引用了原始定义的检验，且移植版必须全部通过，你裁决保留的参考软件错误除外。没有独立依据时，报告注明“科学正确性未经验证”。[示例和实测结果](examples/science/README.md)包括符号反转和 DESeq2 1.48.1 加权对比的标准误错误。

清单之外还有**交叉检验**：生成几百份变异输入，让两份独立写成的实现互相比，分歧由参考软件裁决，再把每处分歧缩减成最小复现。在第一个真实目标上，它找到了一个五层验证全部放过的 bug。

**[GAP 重写复盘](https://github.com/AI4S-YB/VeriPort/blob/main/docs/case-studies/gap-v0.6/README.md)**　两份 Rust 实现各生成了 24 条转录本序列，文件大小只差一个字节。复跑原版后，我们发现这份输入本应报错。文中附七轮交叉检验、逐项科学检查、性能数据和复算脚本。

## 报告说什么

结论是六种之一，工具从不说“可以发布”：

| 结论 | 含义 |
|---|---|
| **不建议重写** | 参考软件在持续维护而且已经够快，或者已有在维护的更快实现。流程在写任何代码之前停下，等研究者决定 |
| **研究者决定不重写** | 如字面 |
| **契约尚未批准** | 如字面 |
| **未达标** | 有缺失或未通过的项，报告逐条列出 |
| **不可发布** | 已锁定的验收证据被改动 |
| **满足契约** | 每项检查都在一次带签名的独立评估中通过，待研究者审查 |

“满足契约”说的是移植与参考软件一致，不是说参考软件是对的。所以报告在结论之后还有：

- **这个结论有多大份量**：验收清单的厚度（用例、检查项、探测、交叉检验的输入，以及在清单**之外**才发现的差异），由工具来数。
- **参考软件自身的问题**：被原样搬过来的疑似 bug 和写死的假设，每条有证据和对结果的影响。
- **性能证据**：用时、内存、硬件计数器、各阶段用时，输出经过校验。
- **复现之后的建议**：下一步值得做什么，分成输出保持一致的和会改变输出的两类。

每一项最后都落到研究者的一个决定上：`veriport decide R0001 --decision keep|fix|upstream --by 姓名`。

## 快速开始

**Windows 实验版**支持在 Windows 写代码，通过 SSH 把构建、测试和验收交给 Linux，也能让服务器持续调度。解压完整 ZIP 后打开 `bin\veriport-ui.exe`，在“环境”页选预设。Windows 端无需安装 WSL。[Windows 上手说明](docs/getting-started.zh-CN.md#windows-桌面版实验性) · [环境操作指南](docs/execution-guide.zh-CN.md) · [验收记录与跨机清单](docs/execution-acceptance.zh-CN.md)

第一次真实运行的完整准备步骤见 **[上手文档](docs/getting-started.zh-CN.md)**。macOS 上从 [Releases](https://github.com/AI4S-YB/VeriPort/releases) 下载压缩包，打开 `VeriPort.app`，按“环境”页做就行，只有准备留出数据时要用终端。Linux 和 Windows 的 WSL 上下载 Linux 的压缩包，运行里面的 `start-web.sh`，同样的界面会在浏览器里打开。命令行的简要版：

需要 Rust 1.100 及以上，以及一个干活的 Agent：[pi](https://pi.dev)（开源，`veriport launch` 默认用它），或 [Claude Code](https://claude.com/claude-code)（桌面界面用它，命令行加 `--agent claude` 选它）。见[用 pi 运行 VeriPort](docs/pi.zh-CN.md)。

```bash
git clone https://github.com/AI4S-YB/VeriPort.git && cd VeriPort
cargo install --path crates/veriport-cli
cargo install --path crates/veriport-ui     # 可选：桌面界面
```

配置一次独立评估方（试用时放在同一台机器上即可；要依赖结果时请用另一台服务器）：

```bash
veriport keygen      # 在评估方运行：打印公钥，私钥留在那里
# 在开发机的 ~/.config/veriport/evaluator.yaml 里写：
#   public_keys: ["<公钥>"]
#   ssh: "eval@server"                 # 留空表示评估方是本机的一个目录
#   remote: "/srv/veriport/{project}"
```

然后开始一次移植。在 Claude Code 里：

```bash
claude --plugin-dir .
```
```
/veriport:port 用 Rust 重写 fastx_trimmer
```

或者无头地在后台运行，用模型网关上的任何模型：

```bash
veriport doctor                                   # 检测 pi、Claude Code、插件和模型网关
veriport -C ~/ports launch --request "用 Rust 重写 fastx_trimmer" --model <模型> --permission-mode bypassPermissions
veriport -C ~/ports runs                          # 每个角色此刻在做什么
```

`veriport launch` 默认用 pi；加 `--agent claude` 改用 Claude Code。`bypassPermissions` 让模型不经确认运行命令；移植要构建和运行参考软件，离不开它。只在你愿意交给它的目录和机器上用。

查看进度和结果：

```bash
veriport status          # 里程碑、五层验证、发现
veriport log             # 谁做了什么，什么被拦下了
veriport history         # 项目存下的各个版本，每一版改了什么
veriport report          # 写出 validation/REPORT.md 并打印结论
veriport-ui ~/ports      # 同样的内容，在窗口里看
```

不用模型、两分钟看完整个循环：重放自带的示例。它埋了两个错误，一个被变形测试发现并定位到读取阶段，另一个在开发数据上看不出来，被交叉检验找到。

```bash
cargo build && VERIPORT=target/debug/veriport examples/readstats/demo.sh /tmp/veriport-demo
```

## 桌面界面

基于 [GPUI](https://www.gpui.rs)。九页，和命令行读同一份数据、用同一套判定逻辑：**环境**（选择调度、构建和验收主机，按本机需要安装工具）、**模型**（用 Base URL 和 API Key 连接服务，再给每个角色选各自的模型）、**任务管理**（新建、查看、停止、继续和删除任务，清理它们的文件夹；一轮没做完时看总结，带着交接做下一轮）、**Agent 活动**（按角色查看工具调用和结果，设置同意规则或打开实时终端）、**决定**（只能由你做的决定，和契约的批准）、**文档**（看契约、规格、理由和报告；规格随时能改，契约批准之前能改）、**总览**（结论、里程碑、五层验证、发现）、**时间线**（每一次评估、每一次被拦下的动作、角色之间的每一次交接）、**历史**（项目存下的各个版本、每一版改了什么，以及退回到其中一版）。

![Claude Code 在“终端”页里分派各个角色](docs/zh/terminal.png)

**在浏览器里用**　Windows、Linux 和 macOS 都可运行 `veriport hosted connect`，通过 SSH 隧道和一次性链接打开 Linux 调度服务器的界面。Linux、macOS 或 WSL 也可直接用 `veriport web` 启动本机会话。

| 运行 | 总览 |
|---|---|
| ![运行页](docs/zh/launch.png) | ![总览](docs/zh/dashboard.png) |

## 语言

| 对象 | 默认 | 怎么改 |
|---|---|---|
| 命令行输出 | 英文 | `veriport --lang zh …` 或 `VERIPORT_LANG=zh` |
| `validation/REPORT.md` | 你提需求时用的语言 | `veriport init --report-lang en\|zh`、`veriport lang zh`，或只对这一份：`veriport report --language zh` |
| Agent 的提示词 | 英文 | 固定。提示词引用的是英文输出，所以 Agent 的运行环境保持默认即可 |
| 桌面界面和网页 | 英文；网页第一次打开时跟随浏览器 | 左下角的语言按钮（会记住选择）、`veriport-ui --lang=zh`，或 `VERIPORT_LANG=zh` |

## 命令

<details>
<summary>全部命令（都接受 <code>-C &lt;目录&gt;</code>）</summary>

| 命令 | 作用 |
|---|---|
| `veriport init --request "…"` | 用内置模板建立项目 |
| `veriport doctor` | 检测 pi、Claude Code、git、插件、模型网关和可用的模型 |
| `veriport launch` / `runs` / `runs stop <编号>` | 在后台启动一次无头的移植；列出运行和它们在做什么；停止其中一个 |
| `veriport web` | 在浏览器里打开 VeriPort。对所有 Agent 拒绝执行 |
| `veriport worth` / `worth set …` | 第一道关口：值不值得重写。画像 Agent 记下带出处的事实，结论由工具推出 |
| `veriport approve` | 批准并锁定契约 |
| `veriport capture --input … --out … -- <命令>` | 运行参考软件，把输出、用时、内存和阶段计数存为参考结果；会运行两次，找出它自己都复现不了的输出 |
| `veriport seal` | 封存新增的参考结果、输入和验收检查；用例比较的输出参考软件自己都复现不了时拒绝 |
| `veriport eval` | 就地运行五层验证，不签名 |
| `veriport submit` | 把当前代码提交给独立评估方，取回签名的评估证明 |
| `veriport crosscheck [--peer <目录>]` | 在清单之外的输入上，与对照实现或参考软件互相比 |
| `veriport shadow <目录>` | 为独立的第二份实现建立工作副本 |
| `veriport bench` | 性能证据：用时、内存、硬件计数器、各阶段用时、输出校验 |
| `veriport issue new\|list` | 参考软件自身的问题 |
| `veriport advice new\|list` | 复现之后的建议 |
| `veriport decide <编号> --decision … --by <姓名>` | 研究者的裁决。对所有 Agent 拒绝执行 |
| `veriport thickness [--against <项目>]` | 验收清单有多厚 |
| `veriport corpus status\|import\|export` | 探测库：同一个软件的各次移植共用 |
| `veriport lang [en\|zh]` | 查看或设置报告的语言 |
| `veriport check` / `status` / `log` / `report [--gate]` | 校验锁；汇总；事件日志；生成报告 |
| `veriport history [<编号> [<编号>]]` | VeriPort 在 `init`、每次评估、里程碑通过和批准契约时用 git 存下的快照；一份快照或两份之间改了哪些文件 |
| `veriport rollback <编号> [--dry-run]` | 把实现退回到一份快照的样子。对所有 Agent 拒绝执行 |
| `veriport finding new\|list`、`milestone`、`tick`、`relock` | 记录与维护 |
| `veriport evaluate`、`keygen` | 评估方：接收、评估并签名；生成签名密钥 |
| `veriport guard` | hook 入口 |

</details>

## 仓库结构

| 路径 | 内容 |
|---|---|
| `crates/veriport-core` | 项目模型、哈希锁、读写防护、评估器、沙箱、评估证明、发现记录、报告 |
| `crates/veriport-cli` | `veriport` 命令，也是 Agent hook 的执行体 |
| `crates/veriport-ui` | 桌面界面 |
| `template/` | 每个移植项目的初始仓库，编译时嵌入程序 |
| `template/vendor/veriport-trace` | 零依赖的小库，移植出的程序用它报告阶段计数 |
| `agents/`、`skills/`、`hooks/`、`.claude-plugin/` | Claude Code 插件：一个入口技能、八个角色 Agent、防护 hook |
| `pi/` | 给 [pi](docs/pi.zh-CN.md) 用的同一套防护和角色 Agent：一个扩展和一份给监督者的说明 |
| `examples/readstats` | 一个完整的小例子，`demo.sh` 可以重放 |
| `docs/` | 上手文档、详细说明和截图 |

## 现状

还在早期，这里照实说。

- **只在一个小目标上完整验证过**：一个 177 行的 bash + awk 脚本（Aiden Lab 计算 Hi-C 图谱分辨率的脚本），由几个不同的模型各移植了一遍。脚本在上游最后一次改动是 2019 年。更大的无人维护的工具是接下来的目标，还不是证据。
- **一句话还做不到完全无人值守。** 留出数据要由人在评估方准备，这是设计使然。
- **环境功能处于试用阶段。** Windows 客户端已通过 OpenSSH 连接本机隔离 Linux，合成示例通过签名验收。两台物理电脑、独立系统账号、断电恢复和真实模型任务仍待验证。
- **hook 约束配合工具规则的 Agent。** 请用受限服务账号、独立管理的验收端及经过实测的沙箱或站点运行器隔离签名密钥与私有用例。

全部已知限制和每个机制的细节见[详细说明](docs/guide.zh-CN.md)。

## 开发

```bash
cargo test --workspace --exclude veriport-ui
VERIPORT=target/debug/veriport examples/readstats/demo.sh /tmp/veriport-demo
claude plugin validate .
```

## 引用

如果你在研究中使用了 VeriPort，欢迎引用以下论文。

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

## 许可

[MIT](LICENSE) © 2026 AI4S-YB
