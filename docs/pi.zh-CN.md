# 用 pi 运行 VeriPort

[English](pi.md)

[pi](https://pi.dev) 是一个开源的编程 Agent（MIT 许可，[earendil-works/pi](https://github.com/earendil-works/pi)）。`veriport launch` 默认用它；加 `--agent claude` 仍然可以用 Claude Code。

两种 Agent 跑的是同一套流程：同一个入口技能（`skills/port`）、同样的六份角色说明（`agents/`）、同样的防护规则、同一个独立评估方、同一份报告。不同的只是把 Agent 接到这些东西上的那一层。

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

   或者 `npm install -g --ignore-scripts @earendil-works/pi-coding-agent`。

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

## 进度汇报

运行期间，另有一个独立的模型调用约每 10 分钟看一次运行记录，用一到三句话说明项目进展到哪了，运行结束时再说一次。它不经过 pi：干活的 Agent 只管派工和交接，不为汇报花回合。结果显示在“Agent 活动”页（网页上是“终端”页）和 `veriport runs` 里。

- 默认用监督者的模型。在“模型”页的“进度汇报”一项，或者用 `--summary-model <模型>`，可以换成便宜的；选“不汇报”或 `--summary-model off` 关掉。
- 每次汇报花一次模型调用；没有新的活动就不调用。
- 只在经模型网关运行时有。用 Agent 自己的登录时没有可以直接调用的接口。
- 汇报只给人看，不进验收报告，也不影响结论。达没达标以 `veriport report` 为准。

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

运行中说话和逐字显示靠的是 pi 的 RPC 方式（`pi --mode rpc`），由 `veriport drive` 驱动；这只在 macOS 和 Linux 上用。Windows 上 pi 仍以 `--mode json` 运行，没有这两项。

没有测试过的：pi 自己的登录（`--own-login`）、Linux 和 Windows、在交互式 pi 里手工载入扩展、从“环境”页安装 pi、从网页启动 pi 运行、在真实中断的 pi 运行上点“接着做”、在桌面界面的输入框里实际打字发送（它和 `veriport runs say` 走同一条路）、监督者正等着角色时发出的话是否在角色交回后送到，以及每个里程碑都拿到签名评估的完整移植。
