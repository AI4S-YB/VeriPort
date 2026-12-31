# 用 pi 运行 VeriPort

[English](pi.md)

[pi](https://pi.dev) 是一个开源的编程 Agent（MIT 许可，[earendil-works/pi](https://github.com/earendil-works/pi)）。`veriport launch` 默认用它；加 `--agent claude` 仍然可以用 Claude Code。

两种 Agent 跑的是同一套流程：同一个入口技能（`skills/port`）、同样的八份角色说明（`agents/`）、同样的防护规则、同一个独立评估方、同一份报告。不同的只是把 Agent 接到这些东西上的那一层。

| | pi（默认） | Claude Code（`--agent claude`） |
|---|---|---|
| 每次工具调用的防护 | `pi/veriport.ts`，一个 pi 扩展，由它去问 `veriport guard` | 插件的 hook（`hooks/hooks.json`） |
| 角色 Agent | `veriport_role` 工具为每个角色单独起一个 pi 进程 | Claude Code 的子 Agent |
| 模型 | 模型网关，或 pi 自己的登录 | 模型网关，或你的 Claude Code 登录 |
| 一直不返回的命令 | 没有自己设 `timeout` 的命令 10 分钟后被停掉；pi 本身没有上限，这个上限是扩展加的 | Claude Code 自带上限 |
| `veriport launch`、`veriport runs` | 支持 | 支持 |
| 桌面界面和网页 | 支持。在“新建任务”页选择 Agent。pi 没有自己的终端：“Agent 活动”页（网页上是“终端”页）从运行记录里读出监督者和每个角色做了什么，并逐字显示它们正在写的话 |
| 运行中对它说话 | 在“Agent 活动”页（网页上是“终端”页）底部的输入框里写，或者用 `veriport runs say <编号> "<话>"`。监督者做完当前这一步后看到；它正在等某个角色干活时，要等那个角色交回来 | 在 Claude Code 自己的终端里输入 | 支持，带 Claude Code 自己的终端，可以在里面输入 |
| 接着跑中断的任务 | 在桌面界面里：接着同一个 pi 会话做（`pi --session`） | 在桌面界面里 |

## 安装和检查

1. 安装 pi（需要 Node.js 22.19 及以上，安装脚本可以一并装上）：

   ```bash
   curl -fsSL https://pi.dev/install.sh | sh
   ```

   Windows 上在 PowerShell 里运行：

   ```powershell
   irm https://pi.dev/install.ps1 | iex
   ```

   装好 Node.js 后，哪个系统上都可以改用 `npm install -g --ignore-scripts @earendil-works/pi-coding-agent`。

   Windows 上 VeriPort 先找独立版的 `pi.exe`，没有再找 npm 或安装脚本装的 `pi.cmd`。`pi.cmd` 不经 cmd.exe 运行：VeriPort 从里面读出入口脚本，直接用 Node.js 启动，任务里的换行、引号和百分号不会被改动。别的工具写的启动脚本如果读不出入口，会显示没有安装。装好后仍显示没有安装时，重新打开 VeriPort，让它拿到新的 PATH。

2. 检查：

   ```bash
   veriport doctor
   ```

   它会列出 `pi` 和 `Claude Code`，并说明一次运行会用哪个。没有 pi 时，启动要加 `--agent claude`。

不需要往 pi 里安装任何东西。启动器只为这一个进程载入 VeriPort 的扩展和入口技能，并关掉你平时装在 pi 里的其他东西（扩展、技能、提示词模板、MCP 服务、项目里的本地配置），这样没有哪次工具调用能绕过防护。

## 选择模型来源

**模型网关**（默认，`http://127.0.0.1:3425`；别的地址用 `--gateway <地址>`；密钥用环境变量 `VERIPORT_GATEWAY_KEY`）。网关要支持 Anthropic Messages 接口。它只登记给被启动的这一个 pi 进程，这个进程用工作目录里单独的 pi 配置目录（`.veriport-runs/pi-config/`）。你平时的 pi 登录、设置和会话不会被读取，也不会被改动。

```bash
veriport -C ~/ports launch --request "用 Rust 重写 fastx_trimmer" --model <模型>
```

**pi 自己的登录**（`--own-login`）。先用 `pi auth` 登录一次，用 `pi --list-models` 看能用哪些模型，模型写成 `提供方/模型`：

```bash
veriport -C ~/ports launch --request "用 Rust 重写 fastx_trimmer" --own-login --model <提供方>/<模型>
```

`--role-model implementer=<模型>` 可以给某个角色单独指定模型，两种 Agent 都适用。

### 思考和上下文大小

经网关运行时，每个模型能不能思考、接受哪些思考档位、上下文和单次输出的上限，都取自网关的模型列表（`/v1/models` 里的 `reasoning`、`reasoning_levels`、`context_window`、`max_output_tokens`）。

- 没有另外设置时，思考档位用 `medium`；模型没有这一档时，取它支持的上一档，例如只有 low、high、max 的模型用 `high`。
- 没有另外设置时，单次输出最多 64000 token。任何情况下都不超过上下文的一半。
- 网关没有说明的，按保守值处理：不思考、上下文 200000、输出 16384。
- “任务管理”页（网页版是“运行”页）和 `veriport launch` 都会显示每个模型将用的值。

要调整，在“模型”页选中一个模型，直接设它的思考、上下文和单次输出。设置跟着模型走：用它的每个角色都按这个运行，从下一次运行开始，对所有工作目录有效。命令行这样写：

```bash
veriport launch --request "..." --model kimi/k3 --thinking low --context 200k --max-output 32k
```

单写一个值，对这次用到的所有模型有效；`--thinking deepseek/deepseek-flash=off` 只改一个模型，可以重复写。命令行不使用“模型”页里存的设置。模型不支持的值会在启动前被拒绝。

实际用的思考档位记在 `pi-sessions/` 的会话文件里（`thinking_level_change`）。

用 pi 自己的登录时，这些由 pi 决定；用 Claude Code 时由 Claude Code 决定。

## 独立审计

正式运行时，实现、验证或性能 Agent 每次交回工作，包括修复后，Pi 都会启动一个独立审计进程。它从当前工作树的 `veriport supervise --json` 结果开始，只能查看和搜索公开文件。监督者会收到工作报告和审计意见。试运行跳过自动调用。使用 Claude Code 时，流程要求监督者单独派出审计员。

可以用 `--role-model auditor=<模型>` 或在“模型”页指定审计模型。每次审计都会增加模型用量和耗时，不占用需求审查的两轮额度。监督者按审计意见派工，只有明确的程序规则会直接拦截操作。两类审计都不会更改签名结果或替你裁决。见[独立审计的处理流程](guide.zh-CN.md#独立审计)。

## 原地打转的 Agent

有的模型会反复执行同样的几条命令。扩展会检查每个 Agent 最近的工具调用：最近 8 次只有 1 到 2 种，或最近 12 次只有 3 种，就不再执行这几条，并告诉它换一步做。它做了别的事以后，这几条命令可以再执行。

继续重发被拒绝的调用，或者一再陷入循环又没有改动文件，这个 Agent 会被停掉。角色被停掉时，监督者会收到说明，可以用新的上下文重新派它；监督者自己被停掉时，这次运行结束。

每次都改一点、又没有进展的情形，这个检查认不出来，由另外的计数处理：角色的一次调用有时间上限（默认 45 分钟，`--role-minutes`），里程碑连续几次没有进展会换路，最后标成受阻。见[详细说明](guide.zh-CN.md#一处做不下去时)。

## 进度汇报

运行期间，另有一个独立的模型调用约每 10 分钟看一次运行记录，用一到三句话说明项目进展到哪了，运行结束时再说一次。它不经过 pi：干活的 Agent 只管派工和交接，不为汇报花回合。结果显示在“Agent 活动”页（网页上是“终端”页）和 `veriport runs` 里。

- 默认用监督者的模型。在“模型”页的“进度汇报”一项，或者用 `--summary-model <模型>`，可以换成便宜的；选“不汇报”或 `--summary-model off` 关掉。
- 每次汇报花一次模型调用；没有新的活动就不调用。
- 只在经模型网关运行时有。用 Agent 自己的登录时没有可以直接调用的接口。
- 汇报只给人看，不进验收报告，也不影响结论。达没达标以 `veriport report` 为准。

## 一轮没做完：总结，再做下一轮

一次运行没有达标就结束时（到了时间上限、被停下、出错，或者自己停在半路），VeriPort 会写一份这一轮的总结：怎么了、时间花在哪里、学到了什么，以及下一轮建议怎么走——接着做、先做小一块，或者先由你做几个决定。总结里有一句可以直接用的任务。它显示在“任务管理”页（网页上是“运行”页）那个任务下面，命令行用 `veriport runs review <编号>` 看。

点“用这个任务做下一轮”，任务会填进启动页，改不改由你，点了“启动”才开始。命令行是 `veriport launch --after <编号>`；不写 `--request` 就用总结里建议的任务。新的监督者先读一份交接 `<编号>.handoff.md`，里面有上一轮的进度、没解决的差异、等你决定的事、总结里的经验，以及更早各轮的概要。

- **范围不变**，或者契约还没批准：在原来的项目里接着做。
- **范围变了**，而原来的契约已经批准：在旁边另建一个项目，沿用上一轮的画像、参考软件、探测输入和能用的代码。旧项目保持原样。缩小的只是移植的范围，验收标准不放松；代码要重新通过新项目的检查，你在旧项目里做过的决定也要重新做。
- 它和“继续”不同：“继续”接着原来的对话往下做，适合中途被打断的运行；下一轮是全新的对话，只带着交接，适合需要换个做法的时候。

总结用监督者的模型，每次一个调用。不到 10 分钟的运行、已经达标的，和停在第一道关口的，不自动写；关掉了进度汇报也不自动写。这些情况可以自己点“总结”。总结是模型根据记录写的，不进验收报告，不影响结论。用 Agent 自己的登录时没有总结，仍然可以做下一轮，交接里只有程序算出来的事实。

## 试运行和正式运行

pi 没有“先问再做”的模式，所以两种权限模式的含义是：

- **试运行**（默认，`--permission-mode acceptEdits`）：可以读写文件，命令只执行单纯的 `veriport` 命令（不带管道、重定向或别的程序）。流程会早早停下。它用来确认 pi、模型和扩展能配合起来。
- **正式运行**（`--permission-mode bypassPermissions`）：命令不经确认直接执行。移植必须构建并运行参考软件，所以只有这种模式能跑完。只在你愿意交出去的目录和机器上用；防护管的是 VeriPort 项目里的文件和 `veriport` 命令，管不到机器上的其他东西。

```bash
veriport -C ~/ports launch --request "用 Rust 重写 fastx_trimmer，源码在 ~/src/fastx_toolkit" \
  --model <模型> --permission-mode bypassPermissions --max-hours 3
veriport -C ~/ports runs          # 监督者和各个角色正在做什么
```

运行期间只有你本人能做的三件事与 Claude Code 相同：第一道关口（`veriport decide W`）、留出数据、一致之后的决定。见[上手文档](getting-started.zh-CN.md)第 6 节。

## 一次运行留下什么

在 `<工作目录>/.veriport-runs/` 里：

| 文件 | 内容 |
|---|---|
| `<编号>.jsonl` | pi 的 JSON 事件流，去掉了逐字增量 |
| `<编号>.brief.json` | 进度汇报 |
| `<编号>.retro.json` | 这一轮的总结 |
| `<编号>.handoff.md` | 这一轮开始时收到的、上一轮的交接 |
| `<编号>.err`、`<编号>.exit` | 出错输出和退出码 |
| `pi-sessions/` | pi 自己的会话文件：监督者一份，每次角色调用各一份 |
| `pi-config/` | 经网关运行时用的 pi 配置目录 |

项目的事件日志（`veriport log`，界面的“时间线”页）对两种 Agent 记录的内容相同：调度、返回和被拦下的调用。

## 验证到了哪一步

在 macOS 上用 pi 1.4.0、经模型网关测试过：

- 防护拦下了对 `veriport/lock.json` 的写入，以及实现 Agent 对 `holdout/` 的读取，两次都记进了事件日志。
- 角色 Agent 在自己的进程里以自己的角色运行，调度和返回都有记录。
- 从一句话开始的正式运行走过了建项目、画像、第一道关口、契约和验证 Agent，进到了实现 Agent。
- 从桌面界面启动的运行，在“Agent 活动”页能看到监督者和各个角色；网页的“运行”页和“终端”页能看到同一次运行。
- pi 会接着 `--session` 指定的会话做，“接着做”靠的就是这一点。
- 逐字显示：监督者和角色正在写的话，在桌面界面和网页上都随着写出来。
- 运行中说话：从网页的输入框和 `veriport runs say` 发出的话，监督者写完当前这段后看到并照做了。
- 思考：kimi-k3.1-pro 的试运行里，监督者和角色都以 `high` 档运行，会话里有思考内容。
- 循环检查：用一个故意交替重发两条命令的假模型，第 8 次调用被拒绝，继续重发到第 14 次时角色被停掉，监督者收到说明。

运行中说话和逐字显示靠的是 pi 的 RPC 方式（`pi --mode rpc`），由 `veriport drive` 驱动；这只在 macOS 和 Linux 上用。Windows 上 pi 仍以 `--mode json` 运行，没有这两项。

VeriPort 要求 pi 0.99.2 或更新：启动用到的命令行参数它都认识（对照过它的源码，没有用这个版本实际运行过）。更旧的 pi 不会启动，并提示怎样升级。

Windows 上找到并启动 npm 或安装脚本装的 pi，只有自动化测试，没有在真实的 Windows 电脑上装过、运行过；从“环境”页用 npm 安装 pi 也一样。

没有测试过的：pi 自己的登录（`--own-login`）、Linux 和 Windows、在交互式 pi 里手工载入扩展、从“环境”页安装 pi、从网页启动 pi 运行、在真实中断的 pi 运行上点“接着做”、在桌面界面的输入框里实际打字发送（它和 `veriport runs say` 走同一条路）、监督者正等着角色时发出的话是否在角色交回后送到，以及每个里程碑都拿到签名评估的完整移植。
