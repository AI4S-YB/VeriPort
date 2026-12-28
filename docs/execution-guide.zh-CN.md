# 开发与验收环境操作指南

## 选择环境

以下命令在项目根目录运行。也可以把 `-C <项目路径>` 放在子命令前。同一台 Windows 电脑可以同时管理使用不同执行机的项目。客户端需要系统 OpenSSH、Git 以及所选 Agent 和插件。只负责编辑和调度时，无需安装 WSL、Rust 和本地链接器。

```powershell
veriport env configure local
veriport env configure windows-linux --execution lab-builder --platform linux-x86_64 --parallel 2 --timeout 1800
veriport env configure hosted --scheduler lab-scheduler
veriport env show
veriport env check
```

三个 configure 命令是三种独立选择。要增加验收方，在相应命令上加 `--evaluator lab-evaluator --sandbox required`。配置存放在用户目录 `~/.config/veriport/environments.yaml`，设置 `VERIPORT_HOME` 可以更改位置。也可按[设计稿](execution-environments.zh-CN.md)的 hosts 和 profiles 结构添加具名配置，运行 `veriport env use <配置名>`。默认提前一层准备材料，`validation_lookahead: 0` 关闭提前准备。当前版本保持每个项目一名验证角色。更换环境会重置项目授权。分支和对照副本创建时沿用主项目的环境。

在对应机器上安装同一协议的 VeriPort。先通过系统 OpenSSH 配置并核验服务器主机指纹，确认 SSH 别名支持免交互认证。远端执行入口固定为 `veriport worker`。SSH 配置负责端口、账号和密钥。VeriPort 开启严格主机校验，禁用代理转发。服务器默认工作根为 `$VERIPORT_HOME/worker`。需要自定义时，在服务器上设置绝对路径 `VERIPORT_WORKER_ROOT`，客户端 `--workdir`、`--scheduler-dir` 或 `--evaluator-dir` 必须匹配相应服务。使用 default 时以服务端设置为准。

## 审核发送范围

```powershell
veriport env preview
veriport env authorize <刚才显示的review值>
veriport env preview --for capture --input tests/fixtures/demo
veriport env authorize <本次review值> --for capture --input tests/fixtures/demo
```

预览只读，授权也不会发起上传。默认范围涵盖源文件和已封存的开发证据。只允许编译时加 `--for build`。还可以选择 `test`、`eval`、`crosscheck`、`dry-run`、`bench`、`evaluation`、`hosted`。按项目、目标角色和目的主机分开授权。授权时内容必须与刚才的预览一致，此后编辑已批准的同路径文件可继续测试。新增路径需重新审核。不要把令牌写入源码，工具只能过滤常见凭证路径。每个包最多 50,000 个文件和 256 MiB。

在 `tests/acceptance/candidate.yaml` 除现有 sources、build、unit 和 bin 外可声明以下字段。封存前通过预览核实文件，已锁定项目先在副本上审查差异。

```yaml
build_inputs: ["libs/local/**", "tests/unit/*.rs"]
unit_fixtures: ["tests/fixtures/m1-core"]
executable: ["src/tools/run.sh"]
```

## 运行和重连

校验 SSH 主机身份后，先运行 `veriport env check`，再预览并授权项目路径。必要时可设置绝对路径 `VERIPORT_SSH_CONFIG` 让系统 OpenSSH 使用一份专用的配置。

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

验证角色一次处理一个里程碑，完成后运行 `veriport prepare M1 --file tests/acceptance/cases/m1.yaml`，每份用例或探测清单各用一次 `--file`。主管在角色交回后执行 `veriport seal --milestone M1`。清单需明确属于该里程碑。发布时再次核对哈希。新参考结果只能采集到未使用过的目录。全局 seal 只适用于没有并发准备任务的兼容流程。

`veriport recover --dry-run` 列出损坏路径、当前和预期哈希、可用快照。也可以加 `--from <备份根目录>` 提供原有相对目录结构。研究者确认后使用 `--apply`，可选 `--milestone M1` 只恢复有归属登记的文件。原有损坏字节和恢复日志保存在用户目录的 vault 中。最后执行 `veriport check`。找不到完全匹配的原件时保留阻塞状态，不要用重新封存或重锁替代恢复。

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
3. 严格模式构建离线进行。可用 `VERIPORT_OFFLINE_REGISTRY` 指向只读的专用 Cargo registry 目录。不要把含凭据的 Cargo 主目录挂入沙箱。在使用参考程序的主机上把已审核的独立程序放进 `VERIPORT_REFERENCE_DIR`。使用 `veriport capture --replayable --input tests/fixtures/c1 --out tests/oracle/c1 -- upper {input} {out}` 记录程序哈希。程序名和两个占位符各占一个参数，Windows PowerShell 中给占位符加单引号。旧命令、版本不符或重放结果不同的运行不提供正式性能数据。
4. 验收前依次执行 `veriport env check`、`veriport env preview --for evaluation`、`veriport env authorize <review> --for evaluation`、`veriport submit` 和 `veriport report`。核对报告中的签名身份、隔离、平台、范围、公开证据、构建输入和留出版本。只采信同一验收端对同一用例配对测得的时间与内存。签名验证成功后还需满足完整契约。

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
