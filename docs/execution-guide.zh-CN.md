# 开发与验收环境操作指南

本指南对应含八阶段改动的源码和本地试用包。用 `veriport env --help`、`veriport hosted --help` 和 `veriport audit --help` 核对安装，客户端和各服务器使用配套构建。仅凭版本号无法确认命令是否齐全。[English](execution-guide.md) · [验收结果及跨机清单](execution-acceptance.zh-CN.md)

## 安装与首次试用

- Windows x64 解压完整 ZIP，双击 `bin\veriport-ui.exe`。命令行用户在解压目录打开 PowerShell，运行 `$env:Path = "$PWD\bin;$env:Path"`。安装系统 OpenSSH 客户端和 Git for Windows。使用代码 Agent 时再安装 Pi 或 Claude Code。构建交给 Linux 后，Windows 无需安装 WSL、Rust 和 Visual Studio Build Tools。
- Linux x86-64 解压配套的 tar.gz，保留 `bin` 和旁边的插件目录。可在解压目录运行 `export PATH="$PWD/bin:$PATH"`。本次 Linux 试用包使用 GNU 目标，需兼容的 glibc。也可在源码根目录用仓库指定的 Rust 运行 `cargo build --release --locked -p veriport-cli`。服务启动脚本要设置固定的程序路径和目录。
- 已有项目先在原调度机运行 `veriport --lang zh audit`，只读列出问题。点“环境”页的“体检与迁移预览”也可以看摘要。首次试用建议使用合成副本。连接之前先核对主机身份，切换环境不会自动上传代码。

## 确认命令在哪台机器运行

在“环境”页查看“本机工具”，或运行 `veriport doctor`。这里列出系统、架构、Shell、Python 3、uv、Windows 的 WSL 发行版检测结果和代理变量状态。Python 和 uv 经过简短的启动检查。Windows 应用商店的占位命令不算可用的 Python。检测 WSL 只列出发行版，不启动它。可选工具缺失不会阻止远程构建。

在项目里运行 `veriport env show` 确认执行机，再用 `veriport env check` 查看构建端的 `reference_tools`。旧执行机可能省略该字段。检测到解释器也要单独核对依赖包和平台支持。直接运行的 Shell 和文件工具仍在 Agent 所在的主机上工作。需要 Linux 时请使用已授权的执行机，或在 WSL 的主目录中使用独立副本。请勿从 Windows 和 WSL 同时写入同一个项目。

跨工具传递文件时，先在项目里创建 `target/veriport-tmp`，各工具都用相同的相对路径。这个目录会随构建缓存清除。需要长期保存的元数据放在 `references/`。Windows 下，原生文件工具和能识别的 Python、Node 内联文件操作遇到 `/tmp`、`/mnt/c/…` 或 `/c/…` 等路径会提示改用相对路径。只在 Bash 内部使用的临时文件不受影响。

Agent 进程继承启动 VeriPort 时已有的代理环境变量。界面只显示是否配置。未设置 `NO_PROXY` 或 `no_proxy` 时默认让回环地址直连。若 Windows 快照失败，检查 `VERIPORT_GIT` 是否指向旧的批处理脚本。可在启动应用的 PowerShell 窗口内运行 `$env:VERIPORT_GIT = (Get-Command git.exe).Source`。该设置仅影响本次终端和子进程。

Windows 解压包也可双击 `scripts\start-native-git.cmd`，仅为这次桌面启动忽略自定义 Git 路径，使用本机 Git。正常双击 `bin\veriport-ui.exe` 会保留已有设置。

新建项目时，`veriport init` 会用找到的 Git 在项目上级目录临时创建一次提交和里程碑工作树。预检失败时，先确认上级目录可写、Git 支持 worktree，再重试。若未找到 Git，仍能建立项目文件，快照和分支需安装 Git 后才能使用。运行 `veriport history` 确认首份快照。仅用于去掉 Windows 长路径前缀并转发参数的旧批处理脚本会直接使用其中的 `git.exe`。包含其他操作的自定义脚本保留原行为。

桌面“Agent 活动”保留原始失败记录。只有同一次派工中，同一个命令或读取路径在失败之后重新发起并成功，才会显示“重试成功”。换路径或换工具后成功不会回改原来的失败记录。

## 选择环境

以下命令在项目根目录运行。也可以把 `-C <项目路径>` 放在子命令前。同一台 Windows 电脑可以同时管理使用不同执行机的项目。客户端需要系统 OpenSSH、Git 以及所选 Agent 和插件。只负责编辑和调度时，无需安装 WSL、Rust 和本地链接器。

```powershell
veriport env configure local
veriport env configure windows-linux --execution lab-builder --platform linux-x86_64 --parallel 2 --timeout 1800
veriport env configure hosted --scheduler lab-scheduler
veriport env show
veriport env check
```

三个 configure 命令是三种独立选择。使用本机调度时，在 local 或 windows-linux 命令上加 `--evaluator lab-evaluator --sandbox required` 可指定验收方。使用 hosted 时，执行机与验收方在服务器的正式项目中配置。配置存放在用户目录 `~/.config/veriport/environments.yaml`，设置 `VERIPORT_HOME` 可以更改位置。也可按[设计稿](execution-environments.zh-CN.md)的 hosts 和 profiles 结构添加具名配置，运行 `veriport env use <配置名>`。默认提前一层准备材料，`validation_lookahead: 0` 关闭提前准备。当前版本保持每个项目一名验证角色。更换环境会重置项目授权。分支和对照副本创建时沿用主项目的环境。

在对应机器上安装同一协议的 VeriPort。先通过系统 OpenSSH 配置并核验服务器主机指纹，确认 SSH 别名支持免交互认证。远端执行入口固定为 `veriport worker`。SSH 配置负责端口、账号和密钥。VeriPort 开启严格主机校验，禁用代理转发。服务器默认工作根为 `$VERIPORT_HOME/worker`。需要自定义时，在服务器上设置绝对路径 `VERIPORT_WORKER_ROOT`，客户端 `--workdir`、`--scheduler-dir` 或 `--evaluator-dir` 必须匹配相应服务。使用 default 时以服务端设置为准。

### Linux 构建入口示例

管理员创建独立构建用户、权限为 0700 的工作目录，在该用户配置只读参考程序和离线依赖。把示例保存到受保护的绝对路径 `/opt/veriport/build-wrapper` 并设为可执行。在专用公钥前加 `restrict,command="/opt/veriport/build-wrapper"`。先测试当前主机能否创建 bubblewrap 所需命名空间，保留 `required` 时隔离不可用会拒绝运行。

```sh
#!/bin/sh
set -eu
umask 077
export PATH="/opt/veriport/bin:$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin"
export VERIPORT_SERVICE=development
export VERIPORT_HOME="$HOME/.config/veriport"
export VERIPORT_WORKER_ROOT="$HOME/private/build"
export VERIPORT_WORKER_SANDBOX=required
export VERIPORT_REFERENCE_DIR=/opt/approved-reference
unset SSH_AUTH_SOCK
cd "$VERIPORT_WORKER_ROOT"
exec /opt/veriport/bin/veriport worker
```

使用 Linux 系统包安装 Git、OpenSSH、sh、bubblewrap、链接器和所需工具链。服务端 stdout 只传协议数据，避免登录脚本打印欢迎语。配置服务器启动器时，先验证 SSH 会话断开后后台进程不会被系统回收。

## 审核发送范围

```powershell
veriport env preview
veriport env authorize <刚才显示的review值>
veriport env preview --for capture --input tests/fixtures/demo
veriport env authorize <本次review值> --for capture --input tests/fixtures/demo
```

预览只读，授权也不会发起上传。默认范围涵盖源文件和已封存的开发证据。只允许编译时加 `--for build`。还可以选择 `test`、`eval`、`crosscheck`、`dry-run`、`bench`、`evaluation`、`hosted`。操作类型用来选择文件。按项目、目标角色和目的主机分开授权，同一目标角色和主机上，不同操作涉及的相同路径共用授权。授权时内容必须与刚才的预览一致，此后编辑已批准的同路径文件可继续测试。新增路径需重新审核。不要把令牌写入源码，工具只能过滤常见凭证路径。每个包最多 50,000 个文件和 256 MiB。

在 `tests/acceptance/candidate.yaml` 除现有 sources、build、unit 和 bin 外可声明以下字段。封存前通过预览核实文件，已锁定项目先在副本上审查差异。

```yaml
build_inputs: ["libs/local/**", "tests/unit/*.rs"]
unit_fixtures: ["tests/fixtures/m1-core"]
executable: ["src/tools/run.sh"]
```

## 运行和重连

校验 SSH 主机身份后，先运行 `veriport env check`，再预览并授权项目路径。按角色查看 `problems` 和 `agent_problems`。后者只影响模型任务，纯构建和测试无需模型。执行端的 `worker_sandbox` 为 `required` 且 `isolation_tested` 为真时，才表示开发作业强制使用且已实测隔离。只安装 bubblewrap 还不够。必要时可设置绝对路径 `VERIPORT_SSH_CONFIG` 让系统 OpenSSH 使用一份专用的配置。

```powershell
veriport build
veriport test
veriport build --detach --id trial-0001
veriport jobs status trial-0001 --wait
veriport jobs list
veriport jobs cancel trial-0001
veriport eval
```

build 与 test 在干净的工作目录运行 candidate.yaml 的 build 和 unit 命令。远端保留任务编号、输入、退出码及日志，客户端保留受限长度的输出和结果。Cargo 位置相对于项目根目录。断线时先查原编号，未收到回执表示状态待确认。相同编号和请求返回已有作业，请求变化时必须改用新编号。收到 cancelled 才代表服务端确认取消。编译成功还需核对 result.success。stale 表示工作区或范围已改变，结果仅供查看。开发评估回传未签名的结果，留出数据保留在评估方。

开发执行端使用独立的受信任构建账号，安装 Linux、VeriPort、Rust、sh 及参考软件。服务端环境变量 `VERIPORT_WORKER_PARALLEL`、`_CPUS`、`_MEMORY_MB`、`_DISK_MB` 和 `_TIMEOUT`（均有 VERIPORT_WORKER 前缀）可以限制请求的资源配置。超时从入队执行管理开始计算。CPU 使用 Linux 亲和性，内存和文件大小使用进程级限制，目录总量轮询检查。共用服务器有总资源隔离要求时应再配置系统级配额或容器。同一工作根下性能任务独占。服务端任务保留在工作根下的 jobs 目录，客户端日志在用户配置目录的 jobs 中。先取回结果再清理。

## 准备、发布与恢复

验证角色一次处理一个里程碑，完成后运行 `veriport prepare M1 --file tests/acceptance/cases/m1.yaml`，每份用例或探测清单各用一次 `--file`。新参考结果只能采集到未使用过的目录。交回后，主管用 `veriport validate --milestone M1` 核验，确认后用 `veriport seal --milestone M1` 封存。无参数的全局封存会纳入所有未封存的验收材料，仅适用于无并发准备任务且全部材料已核对的兼容流程。

### 验收命令共用的文件

公开用例可用 `bash {input}/../normalize.sh` 引用输入目录旁的单个脚本。多个用例也可用 `rustc tests/fixtures/tools/driver.rs` 共用公开的 Rust 测试程序。请写明路径并使用简单文件名。`prepare` 会将这些文件列入清单。封存后，评估器会校验哈希，逐个准备原始输入和变形输入所需的文件。它不会复制整个上级目录，也不会自动寻找测试程序导入的其他文件。参考输出应另行存放。

完整交叉检验要求每组探测都达到声明的输入数。参考软件超时会使本次检验不完整，即使在 `adjudicate: always` 下两份实现给出了相同结果。关闭问题前先重跑受影响的探测，再跑全套检验。VeriPort 保留历史复现材料。原版已确认的差异在缩减后还要再次对照原版，如果出现差异的输出项发生变化，就保留原始样例。未裁定时请先核对问题记录，`expected/` 中可能存放的是对照实现的输出。

用例和交叉探测遇到带空格的文件名时，建议使用 YAML 块字符串，在命令中给文件名加引号。

```yaml
run: |-
  cp {input}/reads.txt {out}/'two words.txt'
```

为兼容旧清单，单行双引号 `run` 字段中类似 `{input}/two\ words.txt` 的路径也会保留显式转义。普通空格仍分隔参数。交叉探测试跑只执行参考命令，移植端命令也需要单独验证。

### 跨里程碑科学对照

例如，M1 的结果依赖 M4 和 M6 的科学对照。保留用例原有归属。验证角色分别准备 M4 和 M6 的对照清单，每份清单只能包含带 `science` 的公开用例，输入放在 `tests/fixtures/`，参考结果放在 `tests/oracle/`。普通用例、留出声明和探测另存，等相应阶段再准备。其他里程碑仅做过 `prepare` 不会自动参与 M1 的核验。

```powershell
veriport prepare M4 --file tests/acceptance/cases/m4-controls.yaml
veriport prepare M6 --file tests/acceptance/cases/m6-controls.yaml
veriport validate --milestone M1 --with-controls M4,M6
```

若使用远端执行机，核验前用相同的 `--milestone M1 --with-controls M4,M6` 参数执行 `veriport env preview --for validate` 和相应授权。查看核验输出中的 `conflicts` 与 `reference_alerts`。前者会阻止封存。仅有后者时，`validate` 也会返回非零退出码。核对原始定义、手算期望值和参考输出，确认参考软件确有偏差后，保留对照和差异记录。主管可单独运行 `veriport seal --milestone M1 --with-controls M4,M6`。同批封存会重新核对文件和归属。M4、M6 仍需另增文件补齐各自的验收用例。

### 先完成公开验证

旧项目如果把工程故障排进待裁决列表，研究者可用 `veriport route-question Q5 --kind engineering` 把该条转到时间线。独立评估准备事项选 `--kind evaluation`。用 `--kind research` 可恢复显示。操作保留原文与编号，不写入裁决。已裁决的问题和控制暂停状态的问题不能转出。原文变更或编号重复时，界面会重新显示问题。

程序发生超时，先用有时限的隔离测试区分运行缓慢与确实无法终止。确认死循环后，移植版应在触发条件下返回明确的非零错误，避免输出无效结果。验收用例应检查该错误、相邻的正常输入和无成功输出。保留参考超时记录供审核，超时本身不能作为移植成功的依据。已锁定的行为约定如需调整，先由研究者审核差异。

独立验收环境尚未就绪时，继续公开用例开发、`veriport eval`、合并和交叉检验。把私有数据需求汇总在 `validation/holdout-request.md`。工程故障用 `veriport raise --kind engineering "构建错误、证据路径和下一步" --milestone M1`，独立提交前的准备事项用 `veriport raise --kind evaluation "请验收方确认留出数据版本"`。两者都只写时间线，不加 `--options`，不产生待裁决编号。可用 `veriport log` 查阅。

公开检查通过后再核对受信公钥、隔离环境和留出数据，运行 `veriport submit`。仅在当前代码的签名结果覆盖该里程碑所需用例并满足契约后，才可标为通过。若须修改已锁定的验收方配置，由研究者先核对全部待锁定材料，亲自重新锁定并同步验收方，复查受影响的结果。

### 恢复初始化中断的 Git 仓库

旧版 Windows 项目若提示缺少 `.git/objects`，先停下写入、备份项目，在项目内运行 `veriport recover --git --dry-run`。只有确认残留来自空仓库初始化中断后，才由研究者运行 `veriport recover --git --apply`。它保留原有 HEAD、配置和项目文件，补建对象目录及排除规则，将当前状态记为 `veriport-snapshots` 上的第一份快照。用 `veriport history` 核对。已有引用、索引、非默认配置或其他 Git 元数据时会拒绝修复。此功能无法还原遗失的提交，请保留原目录并从备份核查。

### 恢复验收材料

`veriport recover --dry-run` 列出损坏路径、当前和预期哈希、可用快照。也可以加 `--from <备份根目录>` 提供原有相对目录结构。研究者确认后使用 `--apply`，可选 `--milestone M1` 只恢复有归属登记的文件。原有损坏字节和恢复日志保存在用户目录的 vault 中。最后执行 `veriport check`。找不到完全匹配的原件时保留阻塞状态，不要用重新封存或重锁替代恢复。

### 旧项目的只读体检与备份

```powershell
veriport --lang zh audit
veriport audit --json
veriport backup-evidence --to ../public-backup
veriport audit --from ../public-backup --json
veriport recover --dry-run --from ../public-backup
```

体检不会启动模型、连接 SSH、执行旧采集命令、写入报告或修改身份标记。`blockers` 非空时退出码为 1。`evaluation_only` 列出只影响独立验收的条件，`review` 列出需要核对的项目。旧命令路径匹配与测试夹具扫描属于静态提示，代码的动态依赖还要在空目录里实测。未登记归属的锁定文件不能靠文件名分配。

`backup-evidence` 需要项目外的全新目录，父目录须已存在。命令按原锁核对并去重保存公开契约和证据，生成 `veriport-evidence.json` 和 `objects/`。公开文件已损坏时停止导出。原锁、Git 引用、工作树、密钥、私有数据、历史证明和任务队列要在各自受控环境另行备份。使用 `--from` 时也支持原有相对路径的普通备份目录。恢复只认项目原锁的哈希。先在副本中演练，确认后执行 `veriport recover --apply --from ../public-backup` 和 `veriport check`，未修复项会继续阻塞。详见[迁移与回退](execution-acceptance.zh-CN.md#旧项目迁移与回退)。

## 独立验收

在批准契约前由研究者填写 `veriport/evaluator.yaml`。以下示例使用与开发执行服务分开的账号，允许两者放在同一台 Linux 服务器上。专用验收电脑同样可用此配置。

```yaml
public_keys: ["替换为验收服务的公钥"]
ssh: lab-evaluator
remote: research-demo
policy_version: 2
sandbox: required
platform: linux-x86_64
holdout_version: blind-v1
```

1. 在验收端安装同版 VeriPort、Rust、链接器、bubblewrap 和依赖，单独设置 `VERIPORT_HOME` 和 `VERIPORT_WORKER_ROOT`。用 `umask 077` 创建服务目录。以评估账号运行一次 `veriport keygen`，只向研究者提供公钥。用专属 SSH 密钥和 `restrict,command="/absolute/path/to/evaluator-wrapper"` 限制入口。包装脚本固定 `VERIPORT_SERVICE=evaluation`、目录和 PATH 后执行 `exec /absolute/path/to/veriport worker`。不要向开发账号开放签名账号的终端或密钥目录。开发账号设置 `VERIPORT_SERVICE=development` 和 `VERIPORT_WORKER_SANDBOX=required`，按需单独预装依赖。
2. 验收方创建 `$VERIPORT_WORKER_ROOT/research-demo`，在此目录下放置自己的 `holdout/` 数据和参考结果。用不含样本信息的版本号写入 `.holdout-version`。批准后在项目运行 `veriport env identity`，研究者核对契约并将输出的 contract 值单独写入验收端的 `.trusted-contract`。信任值不能从提交包自动导入。重新设立基线要用新目录并重新审核。
3. 严格模式构建离线进行。可用 `VERIPORT_OFFLINE_REGISTRY` 指向只读的专用 Cargo registry 目录。不要把含凭据的 Cargo 主目录挂入沙箱。在使用参考程序的主机上把已审核的独立程序放进 `VERIPORT_REFERENCE_DIR`。使用 `veriport capture --replayable --input tests/fixtures/c1 --out tests/oracle/c1 -- upper {input} {out}` 记录程序哈希。程序名和两个占位符各占一个参数，Windows PowerShell 中给占位符加单引号。旧命令、版本不符或重放结果不同的运行不提供正式性能数据。公开用例里的变形关系没有在参考软件上试过就不能封存：在另一台主机上运行时需要这样采集，在采集所用的机器上可以直接重跑原来的命令。
4. 验收前依次执行 `veriport env check`、`veriport env preview --for evaluation`、`veriport env authorize <review> --for evaluation`、`veriport submit` 和 `veriport report`。核对报告中的签名身份、隔离、平台、范围、公开证据、构建输入和留出版本。可重放的参考程序在本机试用和受限验收时均与候选程序配对计时。已知来自其他主机或平台的历史计时不能直接用于计算比值。旧版无主机信息的记录保留兼容行为，正式验收建议升级到 v2。签名验证成功后还需满足完整契约。

**专用电脑已有受控运行服务时**，可以在 v2 策略和环境预设同时明确选择 `sandbox: none` 与 `--sandbox none`，并在评估服务端指定管理员安装的 `VERIPORT_DEDICATED_RUNNER` 绝对路径。这样由站点的独立运行服务负责隔离，VeriPort 不再启动内置 bubblewrap。未配置该服务或探测失败会拒绝验收。接口依次接收阶段（build、case、reference）、候选目录、工作日志目录、输入目录、命令字符串。无目录时为 `-`。站点启动器必须在独立虚拟机或受限进程内按原绝对路径挂载这些目录，清空凭据，禁网，限时、限额并回收子进程。命令仅在该环境内交给 sh 执行。仅日志目录和构建阶段的候选目录可写，测试夹具只读。参考阶段只提供批准的程序目录 `/opt/reference`，隐藏候选目录。保留 `VERIPORT_TRACE` 并透传退出码。内置探测检查私有哨兵、输入和目录权限。机器归属、账号和启动器的全部安全属性仍需管理员核验，SSH 别名无法证明物理隔离。

## 参考程序自验证与裁决

例如原始输出有计数 `stdout.txt` 和按输入顺序排列的 `states.txt`，用例要在 `outputs` 中声明两个文件，且填写可重放的 `reference_run`。在该用例中声明两条关系。

```yaml
metamorphic:
  - transform: shuffle-lines
    file: records
    expect: same
    outputs: [stdout.txt]
    reference_outputs: [states.txt]
  - transform: duplicate
    file: records
    expect: scaled
    factor: 2
    outputs: [stdout.txt]
    reference_outputs: [states.txt]
```

省略两组输出时沿用原来的全部输出比较。显式划分时每个文件必须且只能出现一次。第二组按变换后的输入重放参考程序，完整对比每行。原始输入的差分检查始终覆盖所有输出。新版关系有独立版本标识。更新检查范围后不能沿用已接受的旧差异。

运行 `prepare M1` 后用 `veriport env preview --for validate --milestone M1` 审查需发往开发执行机的新材料，按提示用相同的范围参数授权。执行 `veriport validate --milestone M1`。主管封存时会复查，参考自身违反关系会阻止封存。未声明可重放、缺程序或缺版本的旧记录列入 unverified，需参考比对的新规则会被阻止。开发机不会收到留出材料。

- 使用 `veriport raise "问题" --options "A. 方案甲 B. 方案乙" --related F0001` 提交问题，分支内自动使用里程碑编号。重复旧编号的全部原文保留，核对完历史决定并消除歧义后才能重新作答。
- 运行 `veriport finding checks` 列出失败检查标识和差异程度。使用 `veriport finding link F0001 --check "标识一" --check "标识二"` 将审查记录关联到各自的发现。每个检查独立裁决，关联动作和对审查记录的决定都不会批量放行。接受的差异另列，程度扩大重新阻塞。

## 服务器托管与工作副本

托管模式把正式项目、队列和决定留在 Linux 服务器。客户端选一个**独立空目录**。已有本地项目先按[迁移与验收清单](execution-acceptance.zh-CN.md)检查和备份，在新位置核验，不要在运行中直接搬工作树。Windows 本地调度模式下只要执行机继续运行，已接收的远端任务可继续，本机退出后要等本机恢复才能派下一步。托管模式由服务器接着派发。

### 服务器配置

每个托管服务对应一个项目和一个私有工作根。服务器安装同版 VeriPort 与 Git。需要 Agent 时，在服务器安装 Pi 或 Claude Code 和插件，配置服务器可访问的模型网关与凭据。Windows 上的回环地址在服务器上只指向服务器自己。只跑排队的构建和测试无需模型。调度器执行的是自己账号下的项目配置，必须从调度器重新检测并授权构建和验收目标。对未受信任的源码请配置独立受限执行机，避免在持有登录和模型凭据的调度账号内直接构建。

如下使用示例账号 `vp-scheduler`。由管理员事先建好服务目录、项目和已审核的 OpenSSH 配置。把下列内容保存为仅管理员可修改的包装脚本 `/opt/veriport/scheduler`。构建和验收分别使用不同入口、工作根和系统用户。凭据只放在各自账户。

```sh
#!/bin/sh
set -eu
umask 077
export PATH="/opt/veriport/bin:$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin"
export VERIPORT_HOME="$HOME/.config/veriport"
export VERIPORT_SERVICE=scheduler
export VERIPORT_WORKER_ROOT="$HOME/private/port-a"
export VERIPORT_SCHEDULER_PROJECT="$VERIPORT_WORKER_ROOT/project"
export VERIPORT_SCHEDULER_PORT=41373
export VERIPORT_SCHEDULER_MANAGED=1
unset SSH_AUTH_SOCK
case "${1-}" in
  service) exec /opt/veriport/bin/veriport hosted serve ;;
  "") exec /opt/veriport/bin/veriport worker ;;
  *) exit 2 ;;
esac
```

在 `~/.config/systemd/user/veriport-port-a.service` 中配置用户服务。使用 `systemctl --user daemon-reload`、`systemctl --user enable --now veriport-port-a` 和 `systemctl --user status veriport-port-a` 检查。需要注销后继续运行，由管理员为服务用户配置 linger 或等效进程管理。不要把服务器的 SSH 登录会话设为队列生命周期。

```ini
[Unit]
Description=VeriPort scheduler for port-a
After=network.target

[Service]
ExecStart=/opt/veriport/scheduler service
UMask=0077
Restart=on-failure
RestartSec=3
KillMode=control-group

[Install]
WantedBy=default.target
```

在专用公钥的 `authorized_keys` 行首限定入口，例如 `restrict,port-forwarding,permitopen="127.0.0.1:41373",command="/opt/veriport/scheduler"`。同时由管理员将此账号的 `AllowTcpForwarding` 设为 `local`，限制 `PermitOpen 127.0.0.1:41373`，禁用反向转发、代理转发、TTY 和其他登录入口。构建及验收账号只用 `restrict,command="…"`，无需转发。调度端能操作 Web、发起运行、编辑项目和做决定，**仅向有这些操作权限的研究者发放托管密钥**。机器间使用各自的密钥，避免代理转发。SSH 客户端校验 known_hosts，首次使用要独立核对指纹。

去掉 `VERIPORT_SCHEDULER_MANAGED` 可进行短期试用。首次连接或排队会尝试启动脱离终端的服务，该方式受宿主机清理策略影响，重启后需重新连接。未指定 `VERIPORT_SCHEDULER_PORT` 时使用随机回环端口，生产部署请固定端口并限制转发。控制套接字位于服务工作根的 scheduler 目录，权限为 0600。Web 仅监听 127.0.0.1，一次性链接五分钟内有效。断开 SSH 后关闭页面，重新连接会获得新链接。勿分享链接或浏览器令牌。

### 本机操作

桌面“环境”页选择空目录和“服务器托管”，填 SSH 别名与服务器工作根（可用 default），保存后检测。点击“连接服务器 Web”可以设置服务端的执行与验收主机。桌面和 Web 的“运行”页提供编译、单元测试、状态、日志和取消。涉及增量文件授权先核对清单和目标。路径授权适用于以后对这些路径的编辑，新增路径或切换目标需再次审核。直接运行 cargo 仍在当前终端所在机器执行。

```powershell
veriport env configure hosted --scheduler lab-scheduler
veriport env check
veriport hosted connect
```

上面最后一条命令保持运行，打开它输出的回环链接。在同一空目录另开终端执行下列操作。服务器已有开放分支时，在 checkout 与 schedule 上都加 `--milestone M1`。不同分支分别用独立工作目录。

```powershell
veriport hosted checkout
veriport env preview --for hosted
veriport env authorize <review> --for hosted
veriport hosted push
veriport hosted schedule --id port-a-001 --steps build,test
veriport hosted status port-a-001 --wait
veriport hosted list
```

- checkout 只取候选源码和声明的构建输入。编辑后保存到磁盘，用 push 提交。本地有未提交改动时拒绝拉取，服务器基线变化时拒绝推送。另取空目录比较并合并两份内容。删除必须核对路径后在对应的 checkout 或 push 命令上显式加 `--delete`。每次覆盖前保留双方归档。若出现 pending.json，停止派发，先备份并由管理员比对 before.tar 与 incoming.tar，核对逐文件哈希和预期基线，再将已处理的事务移去只读档案目录。切勿直接解压覆盖活跃项目。
- 主项目可排队 build、test、eval、crosscheck、bench、submit、report。里程碑工作树限 build、test、eval、bench。服务按步骤串行执行，遇到失败停止后续步骤。加 `--after-question Q1` 可等待指定问题的回答，独立作业可以先做。原问题发生变更、源码或证据过期时重新审阅。主项目由 Agent 编辑期间不允许并发交接。
- Ctrl+C 结束连接，服务器任务继续。按原编号查询，切勿靠换编号处理不明状态。取消用 `veriport hosted cancel port-a-001`，再查到 cancelled。若另一个构建机已经接收了独立任务，需在调度服务器上再按执行编号核对或取消。异常中断的执行标成 unknown，不自动重跑。手动重试使用新编号，先确认原操作未发布结果。每步超时由 `VERIPORT_SCHEDULER_TIMEOUT` 设置，默认 3600 秒。
- 状态查询返回各步骤末尾最多 16 KiB 日志，完整日志在服务端 scheduler/queue 下。开发执行机另有自己的输出限额。服务端和客户端的 transfers 目录含源码，应限制权限，核对结果并备份后再按站点政策清理。
