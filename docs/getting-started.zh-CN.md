# 上手：从安装到第一次真实运行

[English](getting-started.md) · 简体中文

这份文档带你走完一次真实测试需要的全部准备：配置 Claude Code，配置 VeriPort，启动一次移植，以及运行中哪几步要你本人来做。这些步骤在 macOS（Apple 芯片）上验证过，没有验证的几处列在文末；Linux 还没有实测。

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
2. “环境”页会查找原生 `claude.exe` 和 Rust。缺少时可从这里安装。插件的命令钩子仍需要 [Git for Windows](https://gitforwindows.org/) 提供的 Git Bash。编译 Rust 程序还需 Visual Studio Build Tools 中的“使用 C++ 的桌面开发”和 Windows SDK。
3. 在“模型”页选择登录方式或配置网关。到“运行”页选择工作目录，填写任务，首次建议选“逐条确认”。启动后，“终端”页直接运行 Windows 版 Claude Code，只有确认目录可信时才接受它的提示。
4. 用 Ctrl+V 粘贴，Ctrl+Shift+C 复制选区。没有选区时 Ctrl+C 发送中断。关闭窗口后运行继续，重新打开同一工作目录，点“看进展”即可重连。点“停止”会结束本次运行及其子进程。

启动和终端使用原生 ConPTY，无需 WSL。评估和性能测试仍依赖 Unix 脚本，Windows 没有本地评估沙箱。需要这些功能时，建议在 Linux 或 [WSL 2](https://learn.microsoft.com/zh-cn/windows/wsl/install) 内单独使用 Linux 版 VeriPort 和 Claude Code，工作目录也放在 Linux 文件系统内。桌面版不会自动切换到 WSL。运行不受信任的程序前，需另外确认评估环境具备隔离能力。

## 不用命令行：在界面里完成（macOS）

下载 macOS 的压缩包，解压，双击里面的 `VeriPort.app`。第一次打开会停在“环境”页：

1. **一键配置**：缺什么装什么。Claude Code 和 Rust 会先测各个下载源（国内镜像、官方源）在你这里的速度，从最快的开始；太慢或断了自动换源，接着已下载的部分继续。也可以自己指定 Claude Code 从哪里下载。评估方会配置成本机的一个目录。缺编译工具时，macOS 会弹出它自己的安装窗口，按提示确认。
2. **模型**页：填服务方给的 Base URL 和 API Key，点“保存并连接”，从列表里选模型；服务方不提供列表时直接写模型名。点“测试这个模型”确认能用。六个角色可以各选各的模型，没单独选的和监督者相同。它们都来自同一个 Base URL，要混用不同厂商，需要一个能提供多家模型的地址。也可以改用 Claude 账号登录。

   ![模型](zh/models.png)

3. 点“下一步”到“运行”页：写一句话，选工作目录，选每条命令先问你还是让它自动运行，选契约（移植什么、做到什么程度）写好后要不要等你批准，启动。
4. 启动后自动转到“终端”页。这里就是 Claude Code 本身：能看到它怎么分派各个角色，点一下就能打字。第一次在一个目录里运行时，它会问是否信任这个目录、是否允许不经确认运行命令；两次默认都选在 No 上，要继续就按 ↓ 再回车。关掉窗口后运行会继续，随时可以停止。它做完一轮后不会退出，而是停下来等你，直到你停止它或到了时间上限。

   ![终端](zh/terminal.png)

5. 需要你的时候，左边的**决定**页会显示数字。名字填一次就会记住，选一项，点“记录”。如果你选了“等我批准”，契约也会出现在这里，带一个“批准并锁定”按钮。正在进行的运行不会自己发现你做了决定，要回到“终端”页对 Claude Code 说一声“继续”；没有在运行时，点“接着做”会替你填好下一次运行要写的那句话。

   ![决定](zh/decide.png)

几点说明：

- Claude Code 装在 `~/.config/veriport/tools`，不需要管理员权限，不改 shell 配置；你自己装过 Claude Code 时用你的那一份。Rust 装在它的标准位置 `~/.cargo` 和 `~/.rustup`。
- 从 npm 或它的国内镜像下载的文件，用 npm 官方的签名核对过才会安装。
- API Key 存在 `~/.config/veriport/connection.json`，只有你本人可读，只发给与它一起保存的那个地址。运行中的 Agent 本来就要用这个密钥访问模型，所以它能读到。
- 应用目前没有 Apple 的开发者签名。macOS 拦下它时，到“系统设置 › 隐私与安全性”里选择“仍要打开”。

下面第 1 到第 3 步是命令行的做法，已经在界面里配置好的可以直接看第 5 步。运行中需要你本人决定的事（6.1 和 6.3）在“决定”页有按钮；准备留出数据（6.2）仍要用命令行。

## Linux 和 Windows（WSL）：在浏览器里完成

Linux 上没有桌面应用，用网页做同样的事：页面、按钮和上面说的一样。Windows 用户如需网页版，可在 WSL 里装 Linux 版，网页会在 Windows 的浏览器里打开。

1. 从 [Releases 页面](https://github.com/AI4S-YB/VeriPort/releases)下载 Linux 的压缩包（一般电脑选 `x86_64`），在 Linux 或 WSL 的终端里解压并启动：

   ```bash
   mkdir -p ~/opt && tar -xzf veriport-<版本>-x86_64-unknown-linux-musl.tar.gz -C ~/opt
   ~/opt/veriport-<版本>-x86_64-unknown-linux-musl/start-web.sh
   ```

2. 浏览器会自动打开。没有打开时，把终端里显示的链接复制过去。链接只能用一次；要换浏览器或再开一次，在那个终端里按回车就有新的。
3. 之后照着网页做：“环境”页一键配置，“模型”页填 Base URL 和 API Key，“运行”页启动。

几点说明：

- **使用时不要关闭那个终端窗口。** 关掉它，网页就停了；已经启动的运行不受影响，重新运行 `start-web.sh` 就能接着看。WSL 是例外：所有 WSL 窗口都关掉后，Windows 可能停掉整个 WSL，运行也会跟着中断。
- 编译工具要管理员密码才能装。缺少时，“环境”页会给出适合你系统的那一行命令，复制到终端里运行即可。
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
| Linux，x86_64 | `x86_64-unknown-linux-musl` | 静态链接，不依赖系统的 glibc。CI 里构建并通过自检（能启动、找到插件、建出项目）；完整流程没有在 Linux 上跑过 |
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

四项都打勾就可以往下走：

```
✓ Claude Code  2.1.353 (Claude Code)  ~/.local/bin/claude
✓ veriport     veriport 0.3.0  ~/.cargo/bin/veriport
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
| 另一台服务器 | `ssh: "eval@server"`，在服务器上运行 `veriport keygen` | 要依赖结果之前的最终评估。这条路径的代码已写好，还没有实测 |

配置目录默认是 `~/.config/veriport`，可以用环境变量 `VERIPORT_HOME` 指到别处。

## 4. 不用模型，先跑一遍内置示例

这一步不花模型额度，约一分钟，用来确认安装、评估方、沙箱和签名都正常：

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

用自己的登录时，把 `--model <模型名>` 换成 `--own-login`。

默认是**试运行**：模型能读写文件，但命令不会被执行，流程会停在第一步。它只用来确认模型、网关和插件都通，一两分钟就结束。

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

“环境”和“模型”页做第 2、3 步的安装和配置，“运行”页填那句话、选工作目录、选每条命令先问你还是自动运行、启动和停止，“终端”页就是正在运行的 Claude Code 本身。用 `veriport launch` 启动的运行和已经结束的运行，在那里逐行显示记录。目录下已经有项目时，“总览”和“时间线”显示结果和过程。界面默认英文，左下角的按钮切换中文。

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

待裁决事项（Q1、Q2…）列在项目的 `decisions/queue.md` 里，`--decision` 写你选的那个选项。

## 7. 看结果

```bash
veriport status      # 结论、里程碑、五层验证、发现
veriport log         # 时间线：谁在什么时候做了什么，哪些操作被拦下
veriport report      # 生成 validation/REPORT.md 并打印结论
veriport-ui <项目目录>
```

结论有六种，只由数字和锁的状态算出来，不看任何 Agent 怎么说。报告里“未达标的原因”一节就是剩下要做的事。

命令行默认输出英文，加 `--lang zh` 或设 `VERIPORT_LANG=zh` 切换。报告文件的语言跟随你提需求时用的语言，也可以用 `veriport lang zh|en` 设置。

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
- 只在 macOS（Apple 芯片）上运行过。Linux 上的沙箱（`bwrap`）和经 SSH 的评估方没有实测。网页（`veriport web`）也只在 macOS 上操作过；Linux 版编译通过，还没有在真实的 Linux 或 WSL 里用过，包括自动打开 Windows 浏览器。
- 这份文档里没有实测的步骤：
  - 用自己的 Claude Code 登录启动（`--own-login`）：历次真实运行都经模型网关。
  - 把插件装成常驻插件（`/plugin marketplace add`），以及在交互式的 Claude Code 里走完整个流程（5.4）。
  - 用 `cargo install` 安装桌面界面：命令行的安装验证过，界面只用 `cargo build` 构建过。
- 全部已知限制见[详细说明](guide.zh-CN.md)。
