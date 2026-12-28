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
