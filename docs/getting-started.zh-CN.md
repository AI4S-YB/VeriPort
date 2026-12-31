# 上手：从安装到第一次真实运行

[English](getting-started.md) · 简体中文

本文介绍本机安装、配置 Claude Code、启动移植和研究者需要参与的步骤。原教程在 macOS（Apple 芯片）上验证。Windows 编辑、Linux 远程构建、独立验收和服务器托管详见[环境操作指南](execution-guide.zh-CN.md)。

整个过程分五步，前四步只做一次：

| 步骤 | 做什么 | 大约用时 |
|---|---|---|
| 1 | 安装 VeriPort | 10 分钟（主要是编译） |
| 2 | 配置 Claude Code 和模型 | 5 分钟 |
| 3 | 配置独立评估方 | 5 分钟 |
| 4 | 不用模型先跑一遍内置示例 | 1 分钟 |
| 5 | 启动一次真实的移植 | 几十分钟到几小时 |

## Windows 桌面版（实验性）

1. 使用 Windows 10 1809 或更新版本的 x64 系统，解压完整的 Windows ZIP 包。双击 `bin\veriport-ui.exe`，保留旁边的 `veriport.exe` 和上一级的插件文件。如果旧包里只有命令行程序，请下载新版桌面包。
2. 安装 [Git for Windows](https://gitforwindows.org/) 并保留 Git Bash，供插件钩子使用。在本地运行 Agent 时安装 Pi 或 Claude Code。仅在 Windows 原生构建 Rust 代码时需要本机 Rust、Visual Studio C++ Build Tools 和 Windows SDK。
3. 在“模型”页选择登录方式或配置网关。在“任务管理”页选择工作目录并填写任务，首次建议选“逐条确认”。启动后进入 **Agent 活动**，只有确认目录可信时才接受信任请求。
4. 点击角色头像查看它的消息、工具调用和结果。再次点击或选“全部”可恢复合并记录。需要打字时打开“实时终端”，用 Ctrl+V 粘贴，用 Ctrl+Shift+C 复制选区。没有选区时 Ctrl+C 会中断任务。关闭窗口后任务会继续，重新打开同一工作目录，在“任务管理”页点“看进展”即可重连。点“停止”会终止本次运行及其子进程。

原生 ConPTY 和 SSH 远程构建都不要求安装 WSL。写代码和调度留在 Windows 时，在“环境”页选择“Linux 远程构建”。希望电脑关机后服务器继续派发任务时，另选一个空目录，选择“服务器托管”。Windows 本机没有内置验收沙箱，请按照[服务安装指南](execution-guide.zh-CN.md)核验隔离和密钥保管条件。

## 不用命令行：在界面里完成（macOS）

下载 macOS 的压缩包，解压，双击里面的 `VeriPort.app`。第一次打开会停在“环境”页：

1. **一键配置**：缺什么装什么。Claude Code 和 Rust 会先测各个下载源（国内镜像、官方源）在你这里的速度，从最快的开始；太慢或断了自动换源，接着已下载的部分继续。也可以自己指定 Claude Code 从哪里下载。评估方会配置成本机的一个目录。缺编译工具时，macOS 会弹出它自己的安装窗口，按提示确认。
2. **模型**页：填服务方给的 Base URL 和 API Key，点“保存并连接”，从列表里选模型；服务方不提供列表时直接写模型名。点“测试这个模型”确认能用。八个角色可以各选各的模型，没单独选的和监督者相同。它们都来自同一个 Base URL，要混用不同厂商，需要一个能提供多家模型的地址。也可以改用 Claude 账号登录。

   ![模型](zh/models.png)

3. 点“下一步”到“任务管理”页：写一句话，选工作目录，选每条命令先问你还是让它自动运行，选契约（移植什么、做到什么程度）写好后要不要等你批准，启动。
4. 启动后进入 **Agent 活动**。点击角色头像筛选，点击“全部”恢复合并记录。需要与 Claude Code 交互时打开“实时终端”。关闭窗口后运行仍会继续，直到你停止它或达到时间上限。

   ![终端](zh/terminal.png)

5. **决定**页显示等待你处理的事项。点“代码与输出”，在右侧栏对照带行号的源码和运行输出。点“看原文”核对完整记录，点“追问原因”请只读的 Agent 查证。要运行程序才能弄清的，点“让 Agent 去查”。选好后填上名字，点“记录”才会生效。如果选了“等我批准”，契约也会出现在这里。批准前可以点“查看和修改”，在**文档**页看契约和规格，按自己的想法改。批准后，打开“实时终端”告诉 Claude Code “继续”。如果任务已经结束，可点“接着做”准备下一次运行。

   ![决定](zh/decide.png)

## 在桌面版处理确认请求

“Agent 活动”会合并 Claude Code 保留的主会话和各角色的子会话记录。正在运行和已经结束的任务都能筛选。一个角色多次受派的记录会合并显示。缺少会话文件或角色元数据时，可能看不到对应记录。

在 **任务管理** 中，运行中的任务点“看进展”即可重连。已结束的交互任务点“继续”，会沿用原来的 Claude 会话、工作目录、模型和启动权限，时间上限重新计时。请保留原会话文件并使用原来的登录方式或网关。相同会话的多次运行归为一个任务。

在 **角色活动** 中点击一条操作，可以展开命令和返回内容。**实时终端** 用于直接查看和操作 Claude Code。两个视图共用同一套确认按钮，切换模式对当前等待的请求也有效。

- **手动确认** 是默认方式。选“仅同意本次”或“拒绝”。如果能识别工具名，可以点“本次及后续同意”来放行该类工具。
- **按规则** 初始选中 Bash 和 Agent 间的 SendMessage。点工具名可增减规则，包括 PowerShell。从手动模式通过确认卡添加规则时，只选中该工具。
- **全部同意** 会对所有识别到的工具确认框逐次选择一次性的 Yes，包括规则以外的工具。工具可以直接执行命令、读写文件或访问网络，请仅用于可信任务。这个选项不会修改 Claude Code 的长期权限。

自动同意仅针对当前运行。切换页面或角色仍然有效，切换任务、在终端输入、关闭窗口或恢复已结束的任务后回到手动确认。目录信任仍需手动选择，契约审批沿用原设置。遇到“待确认”请查看确认卡，无法识别选项时打开“实时终端”处理。没有弹窗就被直接拒绝的操作无法在这里放行。

几点说明：

- Claude Code 装在 `~/.config/veriport/tools`，不需要管理员权限，不改 shell 配置；你自己装过 Claude Code 时用你的那一份。Rust 装在它的标准位置 `~/.cargo` 和 `~/.rustup`。
- 从 npm 或它的国内镜像下载的文件，用 npm 官方的签名核对过才会安装。
- API Key 存在 `~/.config/veriport/connection.json`，只有你本人可读，只发给与它一起保存的那个地址。运行中的 Agent 本来就要用这个密钥访问模型，所以它能读到。
- 应用目前没有 Apple 的开发者签名。macOS 拦下它时，到“系统设置 › 隐私与安全性”里选择“仍要打开”。

下面第 1 到第 3 步是命令行的做法，已经在界面里配置好的可以直接看第 5 步。运行中需要你本人决定的事（6.1 和 6.3）在“决定”页有按钮；准备留出数据（6.2）仍要用命令行。

## Linux 和 Windows（WSL）：在浏览器里完成

Linux 网页版保留“终端”页，按角色筛选和确认卡片仅在桌面版提供。Windows 用户可以直接连接托管服务器。希望在同一台电脑上运行 Linux 网页服务时也可以使用 WSL。

1. 从 [Releases 页面](https://github.com/AI4S-YB/VeriPort/releases)下载 Linux 的压缩包（一般电脑选 `x86_64`），在 Linux 或 WSL 的终端里解压并启动：

   ```bash
   mkdir -p ~/opt && tar -xzf veriport-<版本>-x86_64-unknown-linux-musl.tar.gz -C ~/opt
   ~/opt/veriport-<版本>-x86_64-unknown-linux-musl/start-web.sh
   ```

2. 浏览器会自动打开。没有打开时，把终端里显示的链接复制过去。链接只能用一次；要换浏览器或再开一次，在那个终端里按回车就有新的。
3. 之后照着网页做：“环境”页一键配置，“模型”页填 Base URL 和 API Key，“任务管理”页启动。

几点说明：

- **使用时不要关闭那个终端窗口。** 关掉它，网页就停了；已经启动的运行不受影响，重新运行 `start-web.sh` 就能接着看。WSL 是例外：所有 WSL 窗口都关掉后，Windows 可能停掉整个 WSL，运行也会跟着中断。
- 编译工具和 git 要管理员密码才能装。缺少时，“环境”页会给出适合你系统的那一行命令，复制到终端里运行即可。
- WSL 里把工作目录放在 `~` 下面，不要放在 `/mnt/c` 下，后者读写慢很多。
- 网页只对本机开放，没有链接的人打不开。在远程服务器上运行时，按终端里的提示用 `ssh -L` 转发端口，再在自己的电脑上打开链接。
- 已经把 `bin` 加进 `PATH` 时，直接运行 `veriport web`；`veriport -C <目录> web` 指定工作目录，`--port` 指定端口，`--no-open` 只显示链接。

## 让 Agent 替你配置

第 1 到第 4 步可以交给一个能运行命令的终端 Agent 来做。仓库里有一份写给 Agent 的提示词：[setup-prompt.md](setup-prompt.md)。它会先问你五个问题（源码放哪、怎么连模型、评估方目录、要不要装桌面界面、能不能改 shell 配置文件），然后逐步检查、安装、验证，最后给出一张结果表。

在 [WispTerm](https://github.com/xuzhougeng/wispterm) 里：打开 Copilot 侧边栏（macOS 上 Cmd+Shift+A，Windows 和 Linux 上 Ctrl+Shift+A），把 `setup-prompt.md` 的全文贴进去发送。Claude Code 或其他终端 Agent 同理。

提示词给 Agent 划了边界：不用 `sudo`，不动你的 Claude Code 登录，不读评估方的私钥，不替你做任何决定，也不启动正式运行。启动一次真实的移植（第 5 步）仍然由你来做。

想自己动手，就从下面开始。

## 开始之前

你需要：

- **Rust**：装好 [rustup](https://rustup.rs) 即可，仓库里的 `rust-toolchain.toml` 会自动选用 1.100.1。
- **Claude Code**：命令行里能运行 `claude --version`。本文档对着 2.1.353 验证过。
- **Git**：保存每个项目的各个版本。macOS 上在命令行工具里（`xcode-select --install`），Linux 上用包管理器装。
- **一个能用的模型**，二选一：
  - 你自己的 Claude Code 登录；
  - 一个兼容 Anthropic 接口的模型网关（用它可以换成任意模型）。
- **要重写的那个工具能在这台机器上运行**。VeriPort 靠实际运行参考软件来采集标准答案，跑不起来就没法验证。

## 1. 安装 VeriPort

两种方式选一种。

### 方式一：下载编好的程序

从 [Releases 页面](https://github.com/AI4S-YB/VeriPort/releases)下载对应平台的压缩包：

| 平台 | 文件名里的平台 | 状态 |
|---|---|---|
| macOS，Apple 芯片 | `aarch64-apple-darwin` | 流程在这个平台上完整跑过。不提供 Intel Mac 的包 |
| Linux，x86_64 | `x86_64-unknown-linux-musl` | 正式打包配置使用静态链接。本次环境功能的本地试用包用 Ubuntu 上的 `x86_64-unknown-linux-gnu` 构建 |
| Linux，arm64 | `aarch64-unknown-linux-musl` | 同上 |
| Windows，x86_64 | `x86_64-pc-windows-msvc`（`.zip`） | 实验性，含桌面版和命令行，详见上方 Windows 说明 |

解压，把里面的 `bin` 加进 `PATH`：

```bash
mkdir -p ~/opt && tar -xzf veriport-<版本>-<平台>.tar.gz -C ~/opt
export PATH="$HOME/opt/veriport-<版本>-<平台>/bin:$PATH"     # 加进 ~/.zshrc 才会长期生效
```

解压出的目录同时是程序和 Claude Code 插件，`veriport` 会自己找到它，**不需要**设下面方式二里的 `VERIPORT_PLUGIN_DIR`。后文凡是写 `$VERIPORT_PLUGIN_DIR` 的地方，换成这个解压出的目录。

- macOS 上用浏览器下载的文件会被系统隔离，第一次运行前执行：`xattr -dr com.apple.quarantine ~/opt/veriport-<版本>-<平台>`。
- macOS（Apple 芯片）和 Windows x64 包含桌面版。Linux 和 WSL 上用网页，见上方说明。
- 下载的程序省掉的是编译 VeriPort 本身。移植出来的是 Rust 代码，所以“开始之前”里的 Rust 仍然要装。

### 方式二：从源码构建

```bash
git clone https://github.com/AI4S-YB/VeriPort.git
cd VeriPort
cargo install --path crates/veriport-cli     # 命令行 veriport
cargo install --path crates/veriport-ui      # 可选：桌面界面 veriport-ui
```

`cargo install` 把程序装到 `~/.cargo/bin`。装到那里之后，程序找不到仓库里的插件，所以要告诉它源码目录在哪。把下面这行加进 `~/.zshrc`（或你用的 shell 的配置文件），路径换成你的克隆位置：

```bash
export VERIPORT_PLUGIN_DIR="$HOME/src/VeriPort"
```

确认装好了：

```bash
veriport --version
```

## 2. 配置 Claude Code

> `veriport launch` 默认用 [pi](https://pi.dev)，用 pi 不需要这一节：看**[用 pi 运行 VeriPort](pi.zh-CN.md)**，然后直接到第 3 步。这一节讲的是 Claude Code：桌面界面和网页用它，命令行加 `--agent claude` 选它。

VeriPort 不替代 Claude Code：一次移植就是一个加载了 VeriPort 插件的 Claude Code 会话。这一步要确认三件事：Claude Code 能用，模型能用，插件能被找到。

### 2.1 选一种连接模型的方式

**方式 A：用你自己的 Claude Code 登录。** 先确认不带界面时也能用：

```bash
claude -p "say ok"
```

返回一句话就可以。如果报错（例如登录的订阅不允许命令行使用），在 `claude` 里重新 `/login`，或者改用方式 B。

**方式 B：经模型网关。** 网关是一个兼容 Anthropic 接口的本地或远程服务，VeriPort 默认找 `http://127.0.0.1:3425`。

- 地址不同：每条命令加 `--gateway <地址>`。
- 网关需要密钥：设环境变量 `VERIPORT_GATEWAY_KEY`。
- 模型和网关只通过环境变量交给被启动的那一个进程，并使用工作目录下独立的 Claude Code 配置目录。你平时的登录、设置和插件不会被带进去，也不会被改动。

### 2.2 让 Claude Code 找到插件

- **用 `veriport launch`、桌面界面或网页启动**：不用做任何事，启动器自己加载插件。
- **想在交互式的 Claude Code 里用**：启动时指定插件目录。

  ```bash
  claude --plugin-dir "$VERIPORT_PLUGIN_DIR"
  ```

  或者装成常驻插件：在 Claude Code 里运行 `/plugin marketplace add AI4S-YB/VeriPort`，再 `/plugin install veriport@veriport`。

插件里的防护 hook 要调用 `veriport` 命令。第 1 步装好之后它已经在 `PATH` 里；找不到时，hook 会在 VeriPort 项目里拒绝所有读写，而不是悄悄放行。

### 2.3 检查一遍

```bash
veriport doctor
```

`pi` 和 `Claude Code` 有一项打勾（有一种 Agent 就够），其余三项都打勾，就可以往下走：

```
✓ pi           1.4.0  /opt/homebrew/bin/pi
✓ Claude Code  2.1.353 (Claude Code)  ~/.local/bin/claude
✓ veriport     veriport 0.6.0  ~/.cargo/bin/veriport
✓ plugin dir   ~/src/VeriPort
✓ gateway      http://127.0.0.1:3425, 70 models
    deepseek/deepseek-flash
    …
```

- `plugin dir` 打叉：从源码安装时，`VERIPORT_PLUGIN_DIR` 没设或者没指向克隆下来的仓库；用下载的程序时，`veriport` 被单独挪出了解压目录。
- `gateway` 打叉：用方式 A 时可以忽略；用方式 B 时先把网关启动。
- 模型的名字照这个列表里的写法填。

不想用的模型可以排除。在 `~/.config/veriport/launch.json` 里写：

```json
{"blocked_models": ["某个模型名"]}
```

被排除的模型在列表里显示为灰色，命令行和界面都启动不了它。

## 3. 配置独立评估方

先用公开数据开发、测试、合并即可。正式提交时才需要独立环境和留出数据。若契约批准后再修改评估方配置，请先核对锁定范围，按[操作指南](execution-guide.zh-CN.md)同步评估方。

报告里“满足契约”这个结论只认评估方签过名的结果。评估方持有签名密钥和留出数据，写代码的 Agent 碰不到它。不配置这一步，流程可以运行，但结论到不了“满足契约”。

第一次测试用**本机的另一个目录**当评估方就够了：

```bash
veriport keygen
```

它把私钥写到 `~/.config/veriport/evaluator.key`，并打印一行公钥。把公钥填进 `~/.config/veriport/evaluator.yaml`：

```yaml
public_keys: ["<上一步打印的公钥>"]
ssh: ""                                          # 留空：评估方在本机
remote: "/Users/you/veriport-evaluator/{project}"  # 评估方的目录，要在 Agent 的工作目录之外
```

以后每个新项目都会自动带上这份配置。`{project}` 会换成项目的目录名。

两种部署的保证强度不同：

| 方式 | 配置 | 适合 |
|---|---|---|
| 本机的另一个目录 | `ssh` 留空 | 试用和日常开发。密钥和留出数据与 Agent 在同一台机器上，靠沙箱和 hook 隔开，挡不住刻意构造的命令 |
| 另一台服务器 | `ssh: "eval@server"`，在服务器上运行 `veriport keygen` | 受限验收按 [v2 配置](execution-guide.zh-CN.md#独立验收)操作，真实跨机仍待验证 |

配置目录默认是 `~/.config/veriport`，可以用环境变量 `VERIPORT_HOME` 指到别处。

## 4. 不用模型，先跑一遍内置示例

这一步不花模型额度。请在有 Rust 和 Bash 的 Linux 或 macOS 上运行，通常需要一到几分钟。示例用临时本地目录演示评估和签名，并检查最后的 `report --gate` 退出状态。远程配置和隔离请另按[操作指南](execution-guide.zh-CN.md)验证。

```bash
examples/readstats/demo.sh /tmp/veriport-demo
```

它用自己的临时评估方，不动你第 3 步的配置。最后一行会给出报告的位置，报告开头应该是：

```
Verdict: meets the contract, pending researcher review
```

用界面看这次示例留下的项目（三页：运行、总览、时间线）：

```bash
veriport-ui /tmp/veriport-demo/project
```

## 5. 启动一次真实的移植

选一个空的工作目录。模型会在它下面建出项目目录（名字通常是 `<工具名>-rs`）。把参考工具的源码或安装方式准备好，在那句话里说清楚它在哪。

### 5.1 先试运行，确认连得通

```bash
mkdir -p ~/ports
veriport -C ~/ports launch --request "用 Rust 重写 fastx_trimmer" --model <模型名>
```

用自己的登录时，把 `--model <模型名>` 换成 `--own-login`。这些命令用的是 pi；加 `--agent claude` 改用 Claude Code。

默认是**试运行**：模型能读写文件，但命令不会被执行（用 pi 时只执行 `veriport` 自己的命令），流程会早早停下。它只用来确认模型、网关和插件都通，一两分钟就结束。

### 5.2 正式运行

```bash
veriport -C ~/ports launch --request "用 Rust 重写 fastx_trimmer，源码在 ~/src/fastx_toolkit" \
  --model <模型名> --permission-mode bypassPermissions --max-hours 3
```

**`bypassPermissions` 的意思是模型不经确认运行命令。** 移植要构建和运行参考软件，只有这一档能走完。请只在你愿意交给它的目录和机器上用：

- 一次真实运行里，Agent 用 `pkill -f <名字>` 清理自己的进程时，连带结束了同一用户名下名字相近的其他进程。
- hook 只管 VeriPort 项目里的文件和 `veriport` 命令，管不了模型在项目之外做什么。
- 条件允许的话，用一个专门的系统用户或一台专门的机器来跑。

常用的参数：

| 参数 | 作用 |
|---|---|
| `--model` | 主会话的模型，照 `veriport doctor` 的列表写 |
| `--subagent-model` | 角色 Agent 的模型，默认与主会话相同 |
| `--own-login` | 不经网关，用你自己的 Claude Code 登录 |
| `--max-hours` | 时间上限，默认 3 小时，到点进程被结束；0 表示不限 |
| `--role-minutes` | 一个角色一次调用的时间上限，默认 45 分钟；到点它交代做到哪里然后返回。0 表示不限 |
| `--parallel` | 同时做几个里程碑，默认 2，可以写任何不小于 1 的整数。越大越快，额度也用得越快 |
| `--gateway` | 网关地址 |

运行在后台，关掉终端也继续。查看和停止：

```bash
veriport -C ~/ports runs                  # 每次运行的状态，和每个角色最近在做什么
veriport -C ~/ports runs stop <编号>       # 停止一次运行
```

### 5.3 用界面做同样的事

```bash
veriport-ui ~/ports --launch     # 桌面界面
veriport -C ~/ports web          # 或者在浏览器里（Linux、WSL、macOS）
```

桌面版的“环境”和“模型”页负责安装和配置，“任务管理”页负责新建、查看、停止和继续任务，已结束的任务可以点“删除…”，看清它留下了什么再移到废纸篓，或者只清构建缓存，“Agent 活动”页用于查看各角色记录和确认命令。目录下已有项目时，“文档”用来看和改契约、规格，“总览”和“时间线”显示结果和过程，“历史”显示存下的各个版本。左下角可以切换界面语言。

### 5.4 或者在交互式的 Claude Code 里

```bash
cd ~/ports
claude --plugin-dir "$VERIPORT_PLUGIN_DIR"
```

然后输入：

```
/veriport:port 用 Rust 重写 fastx_trimmer
```

这种方式下每条命令是否放行由 Claude Code 自己的权限设置决定，你可以看着它一步步做。

## 6. 运行中要你本人做的三件事

这三件事工具不让任何 Agent 代做，在对话里说一声也不算数，只认你自己记下的：在界面的“决定”页点（6.1 和 6.3），或者在终端里运行命令。下面的命令都在项目目录里运行，或者加 `-C <项目目录>`。

### 6.1 第一道关口：值不值得重写

画像完成后，工具会判断这个工具值不值得重写。还在维护、效率也够，或者已经有维护中的更快实现时，流程停下：

```bash
veriport worth                                        # 看判断和依据
veriport decide W --decision proceed --by "你的名字"   # 仍然重写
veriport decide W --decision stop --by "你的名字"      # 不做了
```

决定继续之后，用同样的 `launch` 命令再启动一次（在界面里点“接着做”），那句话里写“这个项目已经建好，从 `veriport/ledger.md` 记录的位置接着做”。

### 6.2 准备留出数据

留出数据是开发过程中任何 Agent 都没见过的输入，用来检验实现能否泛化。验证 Agent 只负责提要求，写在项目的 `validation/holdout-request.md` 里：需要哪几组输入，每组用哪条命令采集参考结果。数据要你来准备：

1. 在 Agent 的工作目录之外准备一个暂存目录，把项目里的 `references/` 复制进去（采集命令要用到里面的参考软件）。
2. 按要求把每组输入放到暂存目录的 `holdout/<数据集名>/` 下。数据不要从项目的开发数据里复制。
3. 在暂存目录里照 `holdout-request.md` 给出的命令采集参考结果，形如：

   ```bash
   veriport -C <暂存目录> capture --input holdout/<数据集名> --out holdout/oracle/<用例名> -- '<运行参考软件的命令>'
   ```

   命令结束时提示的 `veriport seal` 在这里不用运行。

4. 把暂存目录里的整个 `holdout/` 放进评估方的目录（第 3 步 `remote` 指向的位置）。

没有留出数据时流程照常推进，但留出这一层没有检查，结论到不了“满足契约”。这是目前一句话入口不能完全无人值守的地方。

### 6.3 一致之后的决定

实现与参考软件一致之后，报告会列出几类等你决定的事。工具只负责把实现做到与参考软件一致；参考软件自身的问题改不改、建议采不采纳，由你定：

```bash
veriport issue list        # 参考软件自身的问题（R0001…）
veriport advice list       # 复现之后的建议（A0001…）
veriport finding list      # 发现记录（F0001…）

veriport decide R0001 --decision keep|fix|upstream --by "你的名字"
veriport decide A0001 --decision accept|decline --by "你的名字"
veriport decide F0001 --decision acceptable|reference-defect|bug --by "你的名字"
```

待裁决事项（Q1、Q2…；做里程碑 M3 时提的写成 QM3-1）列在项目的 `decisions/queue.md` 里，`--decision` 写你选的那个选项。

## 7. 看结果

```bash
veriport status      # 结论、里程碑、五层验证、发现
veriport log         # 时间线：谁在什么时候做了什么，哪些操作被拦下
veriport history     # 存下的各个版本，见第 8 节
veriport report      # 生成 validation/REPORT.md 并打印结论
veriport-ui <项目目录>
```

工作目录里有多个项目时，界面顶部写明正在看哪一个，点名字切换。新任务建出项目后会自动换过去；停在“决定”或“历史”页，或者文档改了还没保存时不换，离开那一页再换。里程碑显示“已合并，待验收”，表示代码已经审查并合并，但验收还没有全部通过。

结论有六种，只由数字和锁的状态算出来，不看任何 Agent 怎么说。报告里“未达标的原因”一节就是剩下要做的事。

命令行默认输出英文，加 `--lang zh` 或设 `VERIPORT_LANG=zh` 切换。报告文件的语言跟随你提需求时用的语言，也可以用 `veriport lang zh|en` 设置。

## 8. 看改了什么，退回到以前

VeriPort 会用 git 给项目存快照：`init` 之后、每次 `eval` 和 `submit`、每个里程碑通过、`approve` 和 `relock` 之后各存一份，不需要 Agent 做任何事。

```bash
veriport history                    # 列出快照：编号、时间、原因、结果、改动的文件数
veriport history --changes          # 最新快照之后改了什么
veriport history <编号>             # 一份快照改了哪些文件；写两个编号就是两份之间
veriport history --regressions      # 以前通过、现在不通过的检查，以及这中间改了什么
veriport rollback <编号> --dry-run  # 退回会动哪些文件
veriport rollback <编号>            # 退回
```

桌面版和 `veriport web` 的“**历史**”页是同一份列表，每一版旁边有“退回到这一版”，确认之后才会动手。

- 退回只动实现（`src/`、`Cargo.toml`、`vendor/`、`tests/unit/`，以及验收清单里算作实现的其他文件）。契约、锁、已封存的证据、`decisions/`、发现记录和事件日志都保持现在的样子。在那份快照里还没有通过的里程碑，不再算通过。
- 不会丢东西：退回之前先存一份现在的样子，再退回到那一份就是撤销。以前的评估不再算数，退回之后要重新运行 `veriport eval`。有运行正在做这个项目时，要先停下它。
- 一次评估让以前通过的检查不通过了，`veriport eval` 和 `veriport submit` 会指出来，新建的发现记录里也写明是哪份快照、之后改了哪些文件。分诊 Agent 从这里开始查。
- Agent 可以看历史，不能退回，也不能改写或删除历史。
- 快照是项目自己的 git 仓库里 `veriport-snapshots` 分支上的提交，不会推送到任何地方。项目本来就是仓库的，你的分支和暂存区不变；项目在一个更大的仓库里面的，会有一个自己的仓库。
- 不进快照的有：留出数据、`references/`、`target/`、运行记录、`.gitignore` 排除的文件，以及超过 20 MB 又不属于实现的文件。
- 没有 git 时，各条命令照常工作，只提示没有存快照；但不能启动运行。用 `VERIPORT_GIT` 可以指定用哪个 git。

## 常见问题

**`veriport doctor` 说找不到插件目录。** `VERIPORT_PLUGIN_DIR` 没有设，或者没有指向含 `.claude-plugin/` 的仓库目录。

**项目里所有读写都被拒绝，提示找不到 `veriport` 命令。** hook 找不到程序。确认 `veriport` 所在的目录（`~/.cargo/bin`，或解压目录里的 `bin`）在 `PATH` 里。

**运行一两分钟就结束，什么都没做。** 那是试运行。正式运行要加 `--permission-mode bypassPermissions`。

**流程在画像之后停下。** 第一道关口判为不建议重写，见 6.1。

**结论一直是“未达标”。** 看报告里“未达标的原因”。常见的是：留出数据还没准备（6.2）；代码在上一次独立评估之后又改过，需要重新 `veriport submit`。

**运行到了时间上限。** 进程被结束，项目停在当时的状态。用同样的命令再启动一次，让它从 `veriport/ledger.md` 接着做。

**想换一个模型各跑一遍做对比。** 每个模型用一个单独的工作目录，其余配置相同。

## 目前验证到什么程度

- 完整流程在一个 177 行的 AWK 脚本上跑通过，先后用过五个模型；更大的工具还没有试。
- 环境功能已在 Windows 与同机隔离 Ubuntu 上验证 SSH、bubblewrap、签名验收和 Web 接口重连。验证范围见[验收记录](execution-acceptance.zh-CN.md)。
- 这份文档里没有实测的步骤：
  - 用自己的 Claude Code 登录启动（`--own-login`）：历次真实运行都经模型网关。
  - 把插件装成常驻插件（`/plugin marketplace add`），以及在交互式的 Claude Code 里走完整个流程（5.4）。
  - 用 `cargo install` 安装桌面界面：命令行的安装验证过，界面只用 `cargo build` 构建过。
- 全部已知限制见[详细说明](guide.zh-CN.md)。
