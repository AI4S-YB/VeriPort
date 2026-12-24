use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use veriport_core::attest::{self, Attestation, Trust};
use veriport_core::eval::{EvalOutcome, Layer};
use veriport_core::events::{self, actor_label, EvalBrief, Group};
use veriport_core::findings::{self, Class};
use veriport_core::guard::{self, Decision, HookInput};
use veriport_core::report::{self, status_label, Summary, Verdict};
use veriport_core::worth::{self, Gate};
use veriport_core::{advice, bench, checks, corpus, crosscheck, launch, lock, refissue, rulings, shadow, template, Project};

#[derive(Parser)]
#[command(name = "veriport", version, about = "把已有的科学计算软件可验证地重写为 Rust")]
struct Cli {
    /// 项目目录，默认为当前目录
    #[arg(short = 'C', long = "dir", global = true, default_value = ".")]
    dir: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 在目录中展开模板仓库，已存在的文件不会被覆盖
    Init {
        /// 用户的原话，例如“用 Rust 重写 STAR”
        #[arg(long, default_value = "")]
        request: String,
    },
    /// 首次批准并锁定契约
    Approve {
        /// 批准人；无人确认的自动流程填 auto
        #[arg(long, default_value = "auto")]
        by: String,
    },
    /// 研究者修改契约或验收标准后重新锁定（Agent 不得运行）
    Relock {
        /// 研究者姓名
        #[arg(long)]
        by: String,
    },
    /// 封存新增的参考结果和验收检查
    Seal,
    /// 校验已锁定的文件未被改动，有改动时以状态码 1 退出
    Check,
    /// 里程碑和发现的汇总
    Status,
    /// 生成 validation/REPORT.md
    Report {
        /// 结论不是“满足契约”时以状态码 1 退出，供 CI 使用
        #[arg(long)]
        gate: bool,
    },
    /// 检测：Claude Code、veriport、插件目录、模型网关和可用的模型（不需要在项目里运行）
    Doctor {
        /// 模型网关的地址
        #[arg(long, default_value = launch::DEFAULT_GATEWAY)]
        gateway: String,
    },
    /// 启动一次移植：无头的 Claude Code 加载插件，从 /veriport:port 开始，在后台运行。-C 是工作目录
    Launch {
        /// 一句话，例如“用 Rust 重写 STAR”
        #[arg(long)]
        request: String,
        /// 主会话的模型，写法见 veriport doctor 的列表；用自己的登录时可以不给
        #[arg(long, default_value = "")]
        model: String,
        /// 角色 Agent 的模型；不给则与主会话相同
        #[arg(long, default_value = "")]
        subagent_model: String,
        /// 模型网关的地址
        #[arg(long, default_value = launch::DEFAULT_GATEWAY)]
        gateway: String,
        /// 不经网关，用你自己的 Claude Code 登录和配置
        #[arg(long)]
        own_login: bool,
        /// acceptEdits（默认，试运行：命令不会被执行，流程停在第一步）| bypassPermissions（正式运行：命令不经确认直接运行）
        #[arg(long, default_value = launch::PERMISSION_MODES[0])]
        permission_mode: String,
        /// 时间上限，小时；0 表示不限
        #[arg(long, default_value_t = 3.0)]
        max_hours: f64,
    },
    /// 列出从这个工作目录启动的运行；runs stop <编号> 停止其中一个
    Runs {
        #[command(subcommand)]
        command: Option<RunsCommand>,
    },
    /// 值不值得重写：流程的第一道关口。不带子命令时显示评估和关口的状态，流程应当停下时返回非零
    Worth {
        #[command(subcommand)]
        command: Option<WorthCommand>,
    },
    /// 验收清单的厚度：通过的是一份多厚的清单。可以与同一个参考软件的其他移植并排比较
    Thickness {
        /// 并排比较的其他项目目录（可重复）
        #[arg(long)]
        against: Vec<PathBuf>,
    },
    /// 探测库：同一个参考软件的各次移植共用的探测输入
    Corpus {
        #[command(subcommand)]
        command: CorpusCommand,
    },
    /// 发现记录
    Finding {
        #[command(subcommand)]
        command: FindingCommand,
    },
    /// 设置里程碑状态：pending | in_progress | passed | blocked
    Milestone { id: String, status: String },
    /// 迭代计数加一
    Tick,
    /// 运行参考软件并把输出保存为参考结果（连同用时、内存和阶段计数）
    Capture {
        /// 输入数据目录，相对项目根目录
        #[arg(long)]
        input: String,
        /// 保存参考结果的新目录，例如 tests/oracle/dev-small
        #[arg(long)]
        out: String,
        /// 参考软件在这份输入上应当返回的退出码。不符时不保存任何结果
        #[arg(long, default_value_t = 0)]
        expect_exit: i32,
        /// 运行参考软件的命令，可用 {input} 和 {out}。它的标准输出、标准错误和退出码
        /// 会存为 {out}/stdout.txt、stderr.txt、exit_code.txt
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// 就地运行五层验证（开发用，结果不签名，不算独立评估）
    Eval {
        /// auto | none | sandbox-exec | bwrap
        #[arg(long, default_value = "auto")]
        sandbox: String,
        /// 保留评估用的临时目录，便于排查
        #[arg(long)]
        keep: bool,
    },
    /// 交叉检验：在验收清单之外的输入上，与对照实现互相比，分歧由参考软件裁决
    Crosscheck {
        /// 对照实现的目录（veriport shadow 建立的副本）。不给时，实现直接与参考软件比
        #[arg(long)]
        peer: Option<PathBuf>,
        /// 随机种子：同一个种子生成同样的输入
        #[arg(long, default_value_t = 20261223)]
        seed: u64,
        /// 每个带变异的探测生成几份输入，默认按探测自己的 count
        #[arg(long)]
        count: Option<usize>,
        /// 只运行这些探测（可重复）。只跑一部分的结果不满足契约对交叉检验的要求
        #[arg(long)]
        probe: Vec<String>,
        /// auto | none | sandbox-exec | bwrap
        #[arg(long, default_value = "auto")]
        sandbox: String,
        /// 不缩减出现分歧的输入
        #[arg(long)]
        no_minimize: bool,
        /// 试跑：每个探测只运行参考命令（默认第一份输入，--count N 抽样前 N 份），不建记录。封存探测之前用它检查写法
        #[arg(long)]
        dry_run: bool,
        /// 保留临时目录，便于排查
        #[arg(long)]
        keep: bool,
    },
    /// 运行基准：用时、峰值内存、硬件计数器、各阶段用时，并与基线和上一版代码比较（性能证据，不计入结论）
    Bench {
        /// 只运行这些基准（可重复）
        #[arg(long)]
        bench: Vec<String>,
        /// 覆盖每条基准声明的重复次数
        #[arg(long)]
        repeat: Option<usize>,
        /// 不运行基线，只测实现
        #[arg(long)]
        no_baselines: bool,
        /// 保留临时目录，便于排查
        #[arg(long)]
        keep: bool,
    },
    /// 复现之后的建议
    Advice {
        #[command(subcommand)]
        command: AdviceCommand,
    },
    /// 研究者的决定：参考软件的问题（R）、建议（A）、发现的归类（F）、待裁决事项（Q）。只能由研究者本人运行
    Decide {
        /// 编号，如 R0001、A0002、F0011、Q5
        id: String,
        /// 问题：keep（保持一致）| fix（改正，偏离参考）| upstream（保持一致并报告上游）；建议：accept | decline；
        /// 发现：acceptable | reference-defect | bug；待裁决事项：选的选项，原样记下
        #[arg(long)]
        decision: String,
        /// 研究者本人的姓名
        #[arg(long)]
        by: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// 参考软件自身的问题：被照原样复现的疑似 bug、写死的假设（只记录，决定留给研究者）
    Issue {
        #[command(subcommand)]
        command: IssueCommand,
    },
    /// 为对照实现建立工作副本（没有实现代码）；副本已存在时，把验收证据的增补同步过去
    Shadow {
        /// 副本的目录，放在项目目录之外
        target: PathBuf,
    },
    /// 把当前代码提交给独立评估环境，取回签名的评估证明
    Submit {
        /// 评估服务器的 SSH 地址，默认读 veriport/evaluator.yaml
        #[arg(long)]
        ssh: Option<String>,
        /// 评估方保存验收证据的目录，默认读 veriport/evaluator.yaml
        #[arg(long)]
        remote: Option<String>,
    },
    /// 评估方：从标准输入接收一次提交，评估后把签名的证明写到标准输出（Agent 不得运行）
    Evaluate {
        /// 评估方保存验收证据和留出数据的目录
        #[arg(long)]
        evidence: PathBuf,
        /// 签名密钥，默认 ~/.config/veriport/evaluator.key
        #[arg(long)]
        key: Option<PathBuf>,
        #[arg(long, default_value = "auto")]
        sandbox: String,
    },
    /// 评估方：生成签名密钥并打印公钥（Agent 不得运行）
    Keygen {
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// 事件日志：谁在什么时候做了什么
    Log {
        /// 只显示最近的若干条
        #[arg(long)]
        limit: Option<usize>,
        /// 只显示一类：eval（评估）| denied（被拦下）| agent（角色调度）
        #[arg(long)]
        only: Option<String>,
    },
    /// 供 Agent 工具调用前的 hook 使用：从标准输入读取调用信息，拒绝时以状态码 2 退出
    Guard,
}

#[derive(Subcommand)]
enum CorpusCommand {
    /// 库里有什么、哪些可以导入、本项目有哪些还没有入库。有可以导入的条目时以状态码 1 退出
    Status {
        /// 库里的哪一格；默认按契约里参考软件的名字
        #[arg(long)]
        shelf: Option<String>,
        /// 指定套用哪个本地探测当模板
        #[arg(long)]
        like: Option<String>,
        /// 文件名对照，形如 库里的名字=本项目里的名字（可重复）
        #[arg(long)]
        map: Vec<String>,
    },
    /// 把本项目的探测输入和交叉检验缩减出的分歧输入存进探测库
    Export {
        /// 库里的哪一格；默认按契约里参考软件的名字
        #[arg(long)]
        shelf: Option<String>,
        /// 单个输入目录的大小上限，MB
        #[arg(long, default_value_t = 8)]
        max_mb: u64,
    },
    /// 把库里别的移植留下的输入导入本项目，生成新的探测（由验证 Agent 运行；之后试跑、封存）
    Import {
        /// 库里的哪一格；默认按契约里参考软件的名字
        #[arg(long)]
        shelf: Option<String>,
        /// 指定套用哪个本地探测当模板；不给时自动挑
        #[arg(long)]
        like: Option<String>,
        /// 文件名对照，形如 库里的名字=本项目里的名字（可重复）
        #[arg(long)]
        map: Vec<String>,
        /// 带变异的条目最多生成几份输入。导入的探测每份输入都要运行参考软件，所以默认不大
        #[arg(long, default_value_t = 20)]
        max_count: usize,
    },
}

#[derive(Subcommand)]
enum AdviceCommand {
    /// 新建一条建议，打印文件路径；正文接着在文件里填写
    New {
        #[arg(long)]
        title: String,
        /// performance | correctness | scope | usability | maintenance
        #[arg(long, default_value = "performance")]
        kind: String,
        /// 做了之后，默认用法下的输出会不会变：no（不变，仍与参考软件一致）| yes（会变）| unknown
        #[arg(long, default_value = "unknown")]
        changes_results: String,
        /// 依据：基准编号、发现编号、论文或已有实现的出处
        #[arg(long)]
        basis: String,
        /// 预期的收益
        #[arg(long, default_value = "")]
        gain: String,
        /// 代价和风险
        #[arg(long, default_value = "")]
        cost: String,
    },
    /// 列出全部建议
    List,
}

#[derive(Subcommand)]
enum IssueCommand {
    /// 新建一条记录，打印文件路径；正文接着在文件里填写
    New {
        #[arg(long)]
        title: String,
        /// bug | assumption | inconsistency | fragile | other
        #[arg(long, default_value = "other")]
        kind: String,
        /// 证据：参考软件的实际输出（tests/oracle/ 下的路径）或源码位置
        #[arg(long)]
        evidence: String,
        /// 影响：谁、在什么情况下会受影响
        #[arg(long)]
        impact: String,
        /// 正常使用时是否影响科学结果：yes | no | unknown
        #[arg(long, default_value = "unknown")]
        affects_results: String,
        /// 移植现在怎么处理：reproduced | excluded
        #[arg(long, default_value = "reproduced")]
        handling: String,
        /// 相关的待裁决事项、发现、建议的编号
        #[arg(long, default_value = "")]
        related: String,
    },
    /// 列出全部记录
    List,
}

#[derive(Subcommand)]
enum FindingCommand {
    /// 新建一条发现记录
    New {
        #[arg(long)]
        title: String,
        /// bug | untriaged | reference-defect | acceptable | optimization | uncovered
        #[arg(long, default_value = "untriaged")]
        class: String,
    },
    /// 列出全部发现记录
    List,
}

#[derive(Subcommand)]
enum RunsCommand {
    /// 停止一次仍在运行的运行（只对从这里启动的进程有效）
    Stop { id: String },
}

fn print_detection(detection: &launch::Detection) {
    let tool = |name: &str, tool: &launch::Tool| match &tool.path {
        Some(path) => println!("✓ {name:<12} {}  {}", tool.version, path.display()),
        None => println!("✗ {name:<12} 没有找到"),
    };
    tool("Claude Code", &detection.claude);
    tool("veriport", &detection.veriport);
    match &detection.plugin {
        Some(dir) => println!("✓ {:<12} {}", "插件目录", dir.display()),
        None => println!("✗ {:<12} 没有找到（VERIPORT_PLUGIN_DIR）", "插件目录"),
    }
    let gateway = &detection.gateway;
    if gateway.reachable {
        println!("✓ {:<12} {}，{} 个模型", "模型网关", gateway.url, gateway.models.len());
        for model in &gateway.models {
            println!("    {}{}", model.id, if model.blocked { "    已排除" } else { "" });
        }
    } else {
        println!("✗ {:<12} {} 连不上：{}", "模型网关", gateway.url, gateway.problem);
        println!("    没有网关也可以用自己的 Claude Code 登录运行：veriport launch --own-login");
    }
    if !detection.blocked.is_empty() {
        println!("排除的模型（blocked_models）：{}", detection.blocked.join("、"));
    }
}

fn print_run(run: &launch::Run) {
    let state = run.state();
    let elapsed = run.elapsed_text();
    let model = if run.config.model.is_empty() { "默认模型" } else { &run.config.model };
    println!("{}  {}  {}  {}  {}", run.id, state.label(), elapsed, model, run.config.request);
    let progress = run.progress();
    for line in &progress.recent {
        println!("    {line}");
    }
    if let Some(result) = &progress.result {
        println!("    {result}");
    }
    if state != launch::State::Running && state != launch::State::Finished && !progress.errors.is_empty() {
        println!("    {}", progress.errors.replace('\n', "\n    "));
    }
    if let Some(project) = run.project() {
        println!("    项目：{}", project.display());
    }
}

#[derive(Subcommand)]
enum WorthCommand {
    /// 记下查到的事实（画像 Agent 运行）。结论由工具推出：效率低或没人维护才值得重写
    Set {
        /// 维护状况：active（持续维护）| stale（很少更新）| abandoned（无人维护）
        #[arg(long)]
        maintenance: String,
        /// 出处：最近一次发布或提交的日期、issue 有没有人回应、现在还能不能构建
        #[arg(long)]
        maintenance_evidence: String,
        /// 效率：low（效率低）| adequate（够用）| high（已经很高）
        #[arg(long)]
        efficiency: String,
        /// 出处：语言和实现方式、量到的用时，或公开的基准
        #[arg(long)]
        efficiency_evidence: String,
        /// 已经在维护、更快、输出与参考软件一致的现成实现（可重复）。有的话不建议再写一份
        #[arg(long)]
        alternative: Vec<String>,
        #[arg(long, default_value = "")]
        note: String,
    },
}

fn print_worth(project: &Project) -> Result<Gate> {
    let gate = worth::gate(project)?;
    match worth::load(project)? {
        None => println!("重写的价值：还没有评估（画像 Agent 运行 veriport worth set）"),
        Some(worth) => {
            println!("重写的价值：{}。{}", worth.value().label(), worth.because());
            println!("  维护  {}：{}", worth.maintenance.label(), worth.maintenance_evidence);
            println!("  效率  {}：{}", worth.efficiency.label(), worth.efficiency_evidence);
            for alternative in &worth.alternatives {
                println!("  现成的更快实现  {alternative}");
            }
            if !worth.note.is_empty() {
                println!("  备注  {}", worth.note);
            }
            println!("关口：{}", gate.label());
            if matches!(gate, Gate::Hold) {
                println!("{}", worth::how_to_decide());
            }
        }
    }
    Ok(gate)
}

fn print_summary(summary: &Summary) {
    println!("{} → Rust", summary.reference);
    println!("结论：{}", summary.verdict.label());
    println!();
    if let Some(worth) = &summary.worth {
        println!("重写的价值      {}：{}；{}", worth.value().label(), worth.because(), summary.gate.label());
    }
    println!("留出数据一致率  {}", summary.concordance_text());
    println!("未解决的 bug    {}", summary.open_bugs);
    println!("未分类的差异    {}", summary.untriaged);
    println!("参数覆盖        {}", summary.coverage_text());
    println!("用时 / 内存     {} / {}", summary.time_text(), summary.memory_text());
    println!("交叉检验        {}", summary.crosscheck_text());
    println!(
        "清单厚度        {}{}",
        summary.thickness.brief(),
        match summary.thickness.escaped() {
            0 => String::new(),
            escaped => format!("；清单之外才发现的差异 {escaped} 条"),
        }
    );
    match &summary.bench {
        Some(evidence) => println!(
            "性能证据        {} 条基准{}；建议 {} 条待决定",
            evidence.benches.len(),
            if evidence.stale() { "，部分是旧代码的结果" } else { "" },
            summary.advice.iter().filter(|advice| advice.open()).count()
        ),
        None => println!("性能证据        还没有基准记录（veriport bench）"),
    }
    println!("参考软件的问题  {}", summary.reference_issues_text());
    let waiting = summary.awaiting_ruling();
    if !waiting.is_empty() || summary.pending_decisions > 0 {
        let ids: Vec<&str> = waiting.iter().map(|finding| finding.id.as_str()).collect();
        println!(
            "等研究者裁决    发现 {} 条{}；待裁决事项 {} 条（veriport decide）",
            waiting.len(),
            if ids.is_empty() { String::new() } else { format!("（{}）", ids.join("、")) },
            summary.pending_decisions
        );
    }
    println!();
    match &summary.evaluation {
        None => println!("五层验证  还没有评估结果"),
        Some(evaluation) => {
            println!("五层验证  {}{}", evaluation.kind(), if evaluation.stale { "（已过期）" } else { "" });
            for layer in Layer::ALL {
                let (passed, total) = evaluation.outcome.tally(layer);
                println!("  {:<10} {passed} / {total}", layer.label());
            }
        }
    }
    println!();
    println!("里程碑 {} / {}", summary.milestones_passed, summary.milestones.len());
    for row in &summary.milestones {
        println!("  {:<6} {:<8} {}", row.milestone.id, status_label(&row.status), row.milestone.title);
    }
    println!();
    println!("发现记录");
    for class in Class::ALL {
        println!(
            "  {:<16} {} 条（未解决 {}）",
            class.label(),
            summary.in_class(class).len(),
            summary.open_in_class(class)
        );
    }
    if !summary.blockers.is_empty() {
        println!();
        println!("未达标的原因");
        for blocker in &summary.blockers {
            println!("  - {blocker}");
        }
    }
}

fn print_outcome(outcome: &EvalOutcome) {
    for layer in Layer::ALL {
        let (passed, total) = outcome.tally(layer);
        println!("  {:<10} {passed} / {total}", layer.label());
    }
    if outcome.holdout_skipped > 0 {
        println!("  有 {} 个留出用例没有运行：这里没有留出数据", outcome.holdout_skipped);
    }
    let failed = outcome.failed();
    if !failed.is_empty() {
        println!();
        println!("未通过的检查");
    }
    for result in failed {
        let place = if result.case.is_empty() { String::new() } else { format!("{} · ", result.case) };
        println!("  ✗ {place}{} · {}", result.layer.label(), result.name);
        if result.total > 0 {
            println!("      一致 {} / {}", result.matched, result.total);
        }
        if !result.stage.is_empty() {
            println!("      首个分歧阶段：{}", result.stage);
        }
        if !result.detail.is_empty() {
            println!("      {}", result.detail);
        }
    }
}

/// 保存证明，把未通过的检查记成发现，打印结果。有检查未通过时返回状态码 1。
fn record(project: &Project, attestation: &Attestation, trust: Trust) -> Result<ExitCode> {
    let body = attestation.body()?;
    let path = attest::save(project, attestation)?;
    let sync = findings::sync_from_eval(project, &body.outcome)?;

    let brief = EvalBrief::from_attestation(attestation, trust)?;
    let (passed, total) = brief.totals();
    let (kind, what) = if body.environment.submitted { ("submit", "独立评估") } else { ("eval", "本地评估") };
    let title = if !brief.build_ok {
        format!("{what}：构建失败")
    } else if brief.failed.is_empty() {
        format!("{what}：{passed} / {total} 项检查全部通过")
    } else {
        format!("{what}：{} 项检查未通过（通过 {passed} / {total}）", brief.failed.len())
    };
    let mut notes = vec![format!("评估方 {}，沙箱 {}", body.environment.host, body.environment.sandbox)];
    if trust != Trust::Independent && body.environment.submitted {
        notes.push("签名的公钥不受信任，不算独立评估".to_string());
    }
    if body.outcome.holdout_skipped > 0 {
        notes.push(format!("{} 个留出用例没有运行", body.outcome.holdout_skipped));
    }
    if !sync.created.is_empty() {
        notes.push(format!("新建发现 {}", sync.created.join("、")));
    }
    events::record_as(project, &events::current_actor(project), kind, title, notes.join("；"), Some(brief));
    print_outcome(&body.outcome);
    println!();
    println!("评估证明：{}", path.strip_prefix(&project.root).unwrap_or(&path).display());
    if !sync.created.is_empty() {
        println!("新建发现记录（未分类）：{}", sync.created.join("、"));
    }
    if !sync.now_passing.is_empty() {
        println!("对应的检查已通过、等待核实后关闭的发现：{}", sync.now_passing.join("、"));
    }
    let ok = body.outcome.build_ok && body.outcome.failed().is_empty();
    Ok(if ok { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

fn submit(project: &Project, ssh: Option<String>, remote: Option<String>) -> Result<ExitCode> {
    let config = attest::evaluator_config(project)?;
    let ssh = ssh.unwrap_or(config.ssh.clone());
    let name = project.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let remote = remote.unwrap_or(config.remote.clone()).replace("{project}", &name);
    if remote.trim().is_empty() {
        bail!("还没有配置独立评估环境：在 veriport/evaluator.yaml 里填写 remote（以及 ssh 和 public_keys）");
    }
    let check = lock::check(project)?;
    if check.approved.is_none() || !check.intact() {
        let changed: Vec<&str> = check.modified.iter().chain(&check.missing).map(String::as_str).collect();
        events::record(project, "rejected", "提交被拦下：已锁定的文件被改动", changed.join("、"));
        bail!("契约未批准或已锁定的文件被改动，不能提交评估（运行 veriport check 查看）");
    }
    if !check.unsealed.is_empty() {
        bail!("有 {} 个验收文件尚未封存，先运行 veriport seal", check.unsealed.len());
    }
    let sources = checks::load(&project.root)?.candidate.sources;
    let local_hash = attest::candidate_hash(&project.root, &sources)?;
    let submission = attest::pack_submission(project, &sources)?;

    let mut command = if ssh.trim().is_empty() {
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command.args(["evaluate", "--evidence", &remote]);
        // 评估方在自己的目录里运行，不继承提交方的当前目录。
        command.current_dir(std::env::temp_dir());
        println!("提交给本机的独立评估目录 {remote}（{} KB）…", submission.len() / 1024);
        command
    } else {
        let mut command = std::process::Command::new("ssh");
        let quoted = format!("'{}'", remote.replace('\'', "'\\''"));
        command.args(["-o", "BatchMode=yes", &ssh, "veriport", "evaluate", "--evidence", &quoted]);
        println!("提交给评估服务器 {ssh}:{remote}（{} KB）…", submission.len() / 1024);
        command
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("无法启动评估方")?;
    let mut stdin = child.stdin.take().context("无法连接评估方的输入")?;
    let writer = std::thread::spawn(move || stdin.write_all(&submission));
    let output = child.wait_with_output()?;
    let _ = writer.join();
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr).trim().to_string();
        events::record(project, "rejected", "提交被评估方拒绝", reason.as_str());
        bail!("评估方拒绝或失败：{reason}");
    }
    let attestation: Attestation =
        serde_json::from_slice(&output.stdout).context("评估方返回的不是评估证明")?;
    let trust = attestation.trust(&config.public_keys)?;
    let body = attestation.body()?;
    if body.candidate != local_hash {
        bail!("评估方评估的代码与本地不一致（指纹不同），证明作废");
    }
    if body.contract != attest::contract_hash(project)? {
        bail!("评估方依据的契约与本项目不同，证明作废");
    }
    match trust {
        Trust::Independent => println!("签名有效，评估方：{}（{}）", body.environment.host, body.environment.sandbox),
        Trust::Local => println!(
            "注意：签名的公钥 {} 不在 veriport/evaluator.yaml 的受信任列表里，这份结果不算独立评估",
            attestation.public_key
        ),
    }
    record(project, &attestation, trust)
}

fn key_path(key: Option<PathBuf>) -> PathBuf {
    key.unwrap_or_else(attest::default_key_path)
}

/// 不需要当前目录是项目的命令。
fn standalone(command: &Command, dir: &Path) -> Option<Result<ExitCode>> {
    Some(match command {
        Command::Doctor { gateway } => {
            let detection = launch::detect(gateway);
            print_detection(&detection);
            let ready = detection.problems(false).is_empty();
            Ok(if ready { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Command::Launch { request, model, subagent_model, gateway, own_login, permission_mode, max_hours } => (|| {
            let config = launch::Config {
                request: request.clone(),
                model: model.clone(),
                subagent_model: subagent_model.clone(),
                gateway: if *own_login { String::new() } else { gateway.clone() },
                permission_mode: permission_mode.clone(),
                max_hours: *max_hours,
            };
            let detection = launch::detect(if *own_login { launch::DEFAULT_GATEWAY } else { gateway });
            let run = launch::start(dir, &config, &detection)?;
            println!("已启动 {}（进程 {}），在后台运行", run.id, run.pid);
            println!("逐条记录：{}", run.log.display());
            println!("查看：veriport -C {} runs　停止：veriport -C {} runs stop {}", dir.display(), dir.display(), run.id);
            if config.permission_mode == "bypassPermissions" {
                println!("注意：这次运行里模型可以不经确认运行任何命令。");
            } else {
                println!("这是试运行：命令不会被执行，流程会停在第一步。正式运行加 --permission-mode bypassPermissions。");
            }
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Runs { command } => (|| {
            let runs = launch::list(dir);
            match command {
                None if runs.is_empty() => println!("这个目录下还没有启动过运行（veriport launch）"),
                None => runs.iter().for_each(print_run),
                Some(RunsCommand::Stop { id }) => {
                    let Some(run) = runs.iter().find(|run| &run.id == id) else {
                        bail!("没有编号为 {id} 的运行");
                    };
                    run.stop()?;
                    println!("已停止 {id}");
                }
            }
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Init { request } => (|| {
            std::fs::create_dir_all(dir).with_context(|| format!("无法创建目录 {}", dir.display()))?;
            let created = template::init(dir, request)?;
            if let (false, Ok(project)) = (created.is_empty(), Project::discover(dir)) {
                events::record(&project, "init", "建立项目", request.as_str());
            }
            println!("已在 {} 新建 {} 个文件", dir.display(), created.len());
            println!("下一步：填写 veriport/profile.md 和 veriport/contract.yaml，然后运行 veriport approve");
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Evaluate { evidence, key, sandbox } => (|| {
            let mut submission = Vec::new();
            std::io::stdin().read_to_end(&mut submission).context("无法读取提交内容")?;
            let attestation = attest::evaluate_submission(evidence, &submission, &key_path(key.clone()), sandbox)?;
            println!("{}", serde_json::to_string(&attestation)?);
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Capture { input, out, expect_exit, command } => (|| {
            // 评估方的目录在第一次提交之前还不是完整的项目，所以这里不要求。
            let root = Project::discover(dir).map(|project| project.root).or_else(|_| std::fs::canonicalize(dir))?;
            // 带空格的参数补上引号，免得拼成一条 shell 命令后被拆开。
            let words: Vec<String> = command
                .iter()
                .map(|word| {
                    if word.chars().any(|c| c.is_whitespace() || c == '\'' || c == '"') && !word.contains('{') {
                        format!("'{}'", word.replace('\'', "'\\''"))
                    } else {
                        word.clone()
                    }
                })
                .collect();
            let record = veriport_core::eval::capture(&root, input, out, &words.join(" "), *expect_exit)?;
            if let Ok(project) = Project::discover(&root) {
                let cost = format!(
                    "输入 {input}；用时 {:.2} 秒，峰值内存 {:.1} MB",
                    record.seconds.unwrap_or(0.0),
                    record.peak_rss_bytes.unwrap_or(0) as f64 / 1048576.0
                );
                events::record(&project, "capture", format!("采集参考结果 {out}"), cost);
            }
            println!(
                "参考结果已保存到 {out}（用时 {:.2} 秒，峰值内存 {:.1} MB）",
                record.seconds.unwrap_or(0.0),
                record.peak_rss_bytes.unwrap_or(0) as f64 / 1048576.0
            );
            println!("下一步：veriport seal");
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Keygen { key } => (|| {
            let path = key_path(key.clone());
            let public = attest::keygen(&path)?;
            println!("签名密钥已写入 {}（不要复制到开发机）", path.display());
            println!("公钥：{public}");
            println!("把公钥填进开发机上 veriport/evaluator.yaml 的 public_keys");
            Ok(ExitCode::SUCCESS)
        })(),
        _ => return None,
    })
}

fn guard_hook() -> ExitCode {
    let mut raw = String::new();
    if std::io::stdin().read_to_string(&mut raw).is_err() {
        return ExitCode::SUCCESS;
    }
    // 输入无法解析时无从判断是否在 veriport 项目内，放行，由哈希锁兜底。
    let Ok(input) = serde_json::from_str::<HookInput>(&raw) else {
        return ExitCode::SUCCESS;
    };
    let report = guard::inspect_hook(&input);
    let project = report.root.clone().map(|root| Project { root });
    let arg = |key: &str| input.tool_input.get(key).and_then(|v| v.as_str()).unwrap_or("");
    let delegation = matches!(input.tool_name.as_str(), "Task" | "Agent");
    let after = input.hook_event_name.as_deref() == Some("PostToolUse");

    if let Some(project) = &project {
        if delegation {
            // 监督者把工作交给角色 Agent，以及角色 Agent 返回。
            let role = guard::role_from_agent_type(Some(arg("subagent_type")));
            let (kind, title) = if after {
                ("returned", format!("{} 返回", actor_label(&role)))
            } else {
                ("delegate", format!("交给{}", actor_label(&role)))
            };
            events::record_as(project, &report.role, kind, title, arg("description"), None);
        } else if let Decision::Deny(reason) = &report.decision {
            events::record_as(project, &report.role, "denied", format!("拦下：{}", report.what), reason.as_str(), None);
        } else if input.tool_name == "Bash" && arg("command").contains("veriport") {
            // 记下是谁在运行，随后启动的 veriport 命令据此给自己的事件署名。
            events::mark_actor(project, &report.role);
        }
    }
    if after {
        return ExitCode::SUCCESS;
    }
    match report.decision {
        Decision::Allow => ExitCode::SUCCESS,
        Decision::Deny(reason) => {
            eprintln!("{reason}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    if let Some(result) = standalone(&cli.command, &cli.dir) {
        return result;
    }

    let project = Project::discover(&cli.dir)?;
    // 先认领 hook 留下的角色记号，免得它被后面的命令误用。
    events::current_actor(&project);
    match cli.command {
        Command::Init { .. }
        | Command::Doctor { .. }
        | Command::Launch { .. }
        | Command::Runs { .. }
        | Command::Guard
        | Command::Evaluate { .. }
        | Command::Keygen { .. }
        | Command::Capture { .. } => {
            unreachable!("已在前面处理")
        }
        Command::Eval { sandbox, keep } => {
            let attestation = attest::evaluate_local(&project, &sandbox, keep)?;
            println!("本地评估（未签名，沙箱 {}）", attestation.body()?.environment.sandbox);
            return record(&project, &attestation, Trust::Local);
        }
        Command::Submit { ssh, remote } => return submit(&project, ssh, remote),
        Command::Crosscheck { seed, probe, count, dry_run: true, .. } => {
            let mut broken = 0;
            for run in crosscheck::dry_run(&project.root, &probe, seed, count.unwrap_or(1))? {
                if !run.has_reference {
                    println!("  – {:<28} {} 份输入；没有参考命令，分歧无法裁决", run.id, run.inputs);
                    continue;
                }
                let missing: Vec<&str> =
                    run.outputs.iter().filter(|(_, lines)| lines.is_none()).map(|(path, _)| path.as_str()).collect();
                let outputs: Vec<String> = run
                    .outputs
                    .iter()
                    .map(|(path, lines)| match lines {
                        Some(lines) => format!("{path} {lines} 行"),
                        None => format!("{path} 没有生成"),
                    })
                    .collect();
                let state = if run.timed_out {
                    "参考软件超时".to_string()
                } else {
                    format!("退出码 {}", run.exit_code.map_or("无".to_string(), |code| code.to_string()))
                };
                // 超时可能是预期中的慢，单独标出，不算写法有问题。
                let suspicious = !run.timed_out && (matches!(run.exit_code, Some(126 | 127)) || missing.len() == run.outputs.len());
                let sampled = if run.sampled > 1 { format!("；抽样 {} 份，参考软件超时 {} 份", run.sampled, run.timeouts) } else { String::new() };
                broken += suspicious as usize;
                println!(
                    "  {} {:<28} {} 份输入；{state}，{:.2} 秒；{}{sampled}",
                    if suspicious { "?" } else if run.timed_out { "…" } else { "✓" },
                    run.id,
                    run.inputs,
                    run.seconds,
                    outputs.join("，")
                );
                if suspicious && !run.stderr.is_empty() {
                    println!("      标准错误：{}", run.stderr);
                }
            }
            println!();
            println!("试跑只运行参考命令，没有建记录。? 请核对：命令找不到，或声明的输出一个都没有生成；… 是参考软件超时。");
            println!("加 --count N 可以对每个探测的前 N 份输入抽样，估计参考软件的超时率。");
            if broken > 0 {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Crosscheck { peer, seed, count, probe, sandbox, no_minimize, keep, .. } => {
            let against = if peer.is_some() { "对照实现" } else { "参考软件" };
            let mut progress = |tally: &crosscheck::ProbeTally| {
                let mut notes = Vec::new();
                for (count, what) in [
                    (tally.candidate_wrong, "实现与参考软件不一致"),
                    (tally.unresolved, "两份实现不一致、没有裁决"),
                    (tally.peer_wrong, "对照实现与参考软件不一致"),
                    (tally.reference_timeout, "参考软件超时"),
                ] {
                    if count > 0 {
                        notes.push(format!("{what} {count}"));
                    }
                }
                let mark = if tally.disagreements() == 0 { "✓" } else { "✗" };
                let notes = if notes.is_empty() { String::new() } else { format!("；{}", notes.join("，")) };
                println!("  {mark} {:<28} 一致 {} / {}{notes}", tally.id, tally.agree, tally.inputs);
            };
            let record = crosscheck::run(crosscheck::Options {
                root: project.root.clone(),
                peer,
                seed,
                count,
                only: probe,
                sandbox,
                keep_work: keep,
                minimize: !no_minimize,
                progress: &mut progress,
            })?;
            let (inputs, bad) = (record.inputs(), record.disagreements());
            let title = if bad == 0 {
                format!("交叉检验：{inputs} 份输入，与{against}没有分歧")
            } else {
                format!("交叉检验：{inputs} 份输入里 {bad} 份有分歧（与{against}比）")
            };
            let mut notes = vec![format!("种子 {seed}，参考软件裁决 {} 份", record.reference_ran())];
            if record.peer_wrong() > 0 {
                notes.push(format!("对照实现有 {} 份与参考软件不一致", record.peer_wrong()));
            }
            if !record.created().is_empty() {
                notes.push(format!("新建发现 {}", record.created().join("、")));
            }
            if !record.complete {
                notes.push("只运行了一部分探测".to_string());
            }
            events::record(&project, "crosscheck", title.as_str(), notes.join("；"));
            println!();
            println!("{title}");
            println!("{}", notes.join("；"));
            if !record.now_passing.is_empty() {
                println!("这次没有再出现分歧、等待核实后关闭的发现：{}", record.now_passing.join("、"));
            }
            if bad > 0 {
                println!("出现分歧的输入已缩减并保存在 {} 下，见对应的发现记录", crosscheck::REPRO_DIR);
                return Ok(ExitCode::from(1));
            }
        }
        Command::Bench { bench: only, repeat, no_baselines, keep } => {
            let mut progress = |result: &bench::BenchResult| {
                let candidate = &result.candidate;
                if !candidate.ok() {
                    println!("  ✗ {:<24} 实现没有跑完：{}", result.id, candidate.failed);
                    return;
                }
                let ipc = candidate.counters.ipc().map_or(String::new(), |ipc| format!("，IPC {ipc:.2}"));
                let verified = match result.verified {
                    Some(true) => "，输出已校验",
                    Some(false) => "，输出校验未通过",
                    None => "，输出未校验",
                };
                println!(
                    "  {} {:<24} 实现 {:.3} 秒（{} 次取最短）{ipc}{verified}",
                    if result.verified == Some(false) { "✗" } else { "✓" },
                    result.id,
                    candidate.seconds_min,
                    candidate.runs
                );
                for baseline in &result.baselines {
                    if baseline.ok() {
                        let ratio = candidate.seconds_min / baseline.seconds_min;
                        let digits = if ratio < 0.095 { 4 } else { 2 };
                        println!(
                            "      {:<22} {:.3} 秒；实现的用时是它的 {ratio:.digits$} 倍",
                            baseline.name, baseline.seconds_min
                        );
                    } else {
                        println!("      {:<22} 没有跑完：{}", baseline.name, baseline.failed);
                    }
                }
                let total: f64 = candidate.stages.iter().map(|stage| stage.seconds).sum();
                if total > 0.0 {
                    let shares: Vec<String> = candidate
                        .stages
                        .iter()
                        .map(|stage| format!("{} {:.0}%", stage.name, stage.seconds / total * 100.0))
                        .collect();
                    println!("      各阶段：{}", shares.join("，"));
                }
            };
            let record = bench::run(bench::Options {
                root: &project.root,
                only: &only,
                repeat,
                skip_baselines: no_baselines,
                keep_work: keep,
                progress: &mut progress,
            })?;
            println!();
            println!("测量机器：{}", record.machine.label());
            if record.machine.counters.is_empty() {
                println!("这台机器上拿不到硬件计数器（Linux 上需要 perf）");
            }
            let summary = report::summarize(&project)?;
            if let Some(evidence) = &summary.bench {
                for change in &evidence.changes {
                    println!(
                        "与上一版代码相比：{} 用时 {:.3} 秒 → {:.3} 秒（变为 {:.2} 倍）",
                        change.id,
                        change.before,
                        change.after,
                        change.factor()
                    );
                }
            }
            if !summary.hints.is_empty() {
                println!();
                println!("提示：");
                for hint in &summary.hints {
                    println!("  - {hint}");
                }
            }
            let slowest = record
                .benches
                .iter()
                .filter(|result| result.candidate.ok())
                .map(|result| format!("{} {:.3} 秒", result.id, result.candidate.seconds_min))
                .collect::<Vec<_>>()
                .join("，");
            events::record(&project, "bench", format!("基准：{} 条", record.benches.len()), slowest);
            println!();
            println!("记录已保存到 {}/。这是性能证据，不计入报告的结论", bench::RUNS_DIR);
        }
        Command::Advice { command } => match command {
            AdviceCommand::New { title, kind, changes_results, basis, gain, cost } => {
                let by = actor_label(&events::current_actor(&project));
                let path = advice::create(
                    &project,
                    &advice::New {
                        title: &title,
                        kind: &kind,
                        changes_results: &changes_results,
                        basis: &basis,
                        gain: &gain,
                        cost: &cost,
                        by: &by,
                    },
                )?;
                let rel = path.strip_prefix(&project.root).unwrap_or(&path);
                let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                events::record(&project, "advice", format!("新建建议 {id}"), title.as_str());
                println!("{}", rel.display());
            }
            AdviceCommand::List => {
                for advice in advice::load_all(&project)? {
                    println!(
                        "{:<6} {:<6} {:<8} {}  [{}]",
                        advice.id,
                        advice.kind_label(),
                        advice.status_label(),
                        advice.title,
                        advice.effect.label()
                    );
                    for problem in &advice.problems {
                        println!("       ! {problem}");
                    }
                }
            }
        },
        Command::Decide { id, decision, by, note } => {
            let title = match rulings::kind(&id) {
                Some(rulings::Kind::Issue) => {
                    refissue::load_all(&project)?.into_iter().find(|issue| issue.id == id).map(|issue| issue.title)
                }
                Some(rulings::Kind::Advice) => {
                    advice::load_all(&project)?.into_iter().find(|advice| advice.id == id).map(|advice| advice.title)
                }
                Some(rulings::Kind::Finding) => {
                    findings::load_all(&project)?.into_iter().find(|finding| finding.id == id).map(|finding| finding.title)
                }
                Some(rulings::Kind::Question) => {
                    rulings::questions(&project).contains(&id).then(|| "待裁决事项".to_string())
                }
                Some(rulings::Kind::Worth) => worth::load(&project)?
                    .map(|worth| format!("值不值得重写：画像判断{}", worth.value().label())),
                None => None,
            };
            let Some(title) = title else {
                bail!("没有编号为 {id} 的问题、建议、发现或待裁决事项（veriport issue list / advice list / finding list，decisions/queue.md）；W 要等画像记下重写价值的评估之后才能决定");
            };
            let ruling = rulings::decide(&project, &id, &decision, &by, &note)?;
            events::record(&project, "decide", format!("研究者对 {id} 的决定：{}", ruling.decision), format!("{title}；决定人 {}", ruling.by));
            println!("已记录：{id}（{title}）→ {}，决定人 {}", ruling.decision, ruling.by);
        }
        Command::Issue { command } => match command {
            IssueCommand::New { title, kind, evidence, impact, affects_results, handling, related } => {
                let found_by = actor_label(&events::current_actor(&project));
                let path = refissue::create(
                    &project,
                    &refissue::New {
                        title: &title,
                        kind: &kind,
                        evidence: &evidence,
                        impact: &impact,
                        affects_results: &affects_results,
                        handling: &handling,
                        related: &related,
                        found_by: &found_by,
                    },
                )?;
                let rel = path.strip_prefix(&project.root).unwrap_or(&path);
                let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                events::record(&project, "issue", format!("记下参考软件自身的问题 {id}"), title.as_str());
                println!("{}", rel.display());
            }
            IssueCommand::List => {
                for issue in refissue::load_all(&project)? {
                    println!(
                        "{:<6} {:<10} {}  [影响科学结果：{}；{}；{}]",
                        issue.id,
                        issue.kind_label(),
                        issue.title,
                        issue.affects_label(),
                        issue.handling_label(),
                        issue.decision_label()
                    );
                    for problem in &issue.problems {
                        println!("       ! {problem}");
                    }
                }
            }
        },
        Command::Shadow { target } => {
            let outcome = shadow::prepare(&project, &target)?;
            if outcome.created {
                events::record(&project, "shadow", "建立对照实现的工作副本", target.display().to_string());
                println!("已建立对照实现的副本：{}（{} 个文件）", target.display(), outcome.copied);
                if outcome.left_out > 0 {
                    println!("没有带过去的实现文件 {} 个。副本最好在第一份实现动笔之前建立", outcome.left_out);
                }
                println!("下一步：让另一个实现 Agent（最好换一个模型）在副本里工作，它不应读取本项目的 src/");
            } else {
                println!("已同步契约、规格和验收证据：更新 {} 个文件", outcome.copied);
            }
        }
        Command::Log { limit, only } => {
            let group = match only.as_deref() {
                None => None,
                Some("eval") => Some(Group::Eval),
                Some("denied") => Some(Group::Denied),
                Some("agent") => Some(Group::Agent),
                Some(other) => bail!("未知的类别 {other}，可选：eval | denied | agent"),
            };
            let all: Vec<_> = events::load(&project).into_iter().filter(|e| group.is_none_or(|g| e.group() == g)).collect();
            let skip = limit.map_or(0, |limit| all.len().saturating_sub(limit));
            let mut date = String::new();
            for event in &all[skip..] {
                if event.date() != date {
                    date = event.date().to_string();
                    println!("── {date}");
                }
                println!("{}  {:<10} {}", event.clock(), actor_label(&event.actor), event.title);
                if let Some(brief) = &event.eval {
                    let layers: Vec<String> = Layer::ALL
                        .into_iter()
                        .zip(&brief.layers)
                        .map(|(layer, (passed, total))| format!("{} {passed}/{total}", layer.label()))
                        .collect();
                    println!("          {}", layers.join("  "));
                    for failed in &brief.failed {
                        let stage = if failed.stage.is_empty() { String::new() } else { format!("（首个分歧阶段 {}）", failed.stage) };
                        println!("          ✗ {} · {} · {}{stage}", failed.case, failed.layer, failed.name);
                    }
                }
                if !event.detail.is_empty() {
                    println!("          {}", event.detail);
                }
            }
            if all.is_empty() {
                println!("还没有事件");
            }
        }
        Command::Approve { by } => {
            // 没有评估过值不值得重写，就不批准契约。老项目（契约里写着 rationale）不受影响。
            if matches!(worth::gate(&project)?, Gate::NotAssessed) && project.contract()?.rationale.is_empty() {
                bail!("还没有评估值不值得重写：先由画像 Agent 运行 veriport worth set，再批准契约");
            }
            let lock = lock::approve(&project, &by)?;
            let files = lock.contract.map(|c| c.files.len()).unwrap_or(0);
            events::record(&project, "approve", "契约批准并锁定", format!("批准人 {by}，{files} 个文件"));
            println!("契约已批准并锁定（批准人：{by}，{files} 个文件）");
        }
        Command::Relock { by } => {
            if by.trim().is_empty() || by == "auto" {
                bail!("relock 需要研究者本人的姓名");
            }
            let lock = lock::relock(&project, &by)?;
            events::record(&project, "relock", "研究者重新锁定契约和证据", format!("批准人 {by}"));
            println!("已重新锁定（批准人：{by}，证据文件 {} 个）", lock.evidence.len());
        }
        Command::Seal => {
            let added = lock::seal(&project)?;
            if !added.is_empty() {
                let shown: Vec<&str> = added.iter().take(6).map(String::as_str).collect();
                let more = if added.len() > shown.len() { format!(" 等 {} 个", added.len()) } else { String::new() };
                events::record(&project, "seal", format!("封存 {} 个证据文件", added.len()), format!("{}{more}", shown.join("、")));
            }
            println!("新封存 {} 个文件", added.len());
            for rel in added {
                println!("  {rel}");
            }
        }
        Command::Check => {
            let check = lock::check(&project)?;
            for rel in &check.modified {
                println!("被修改  {rel}");
            }
            for rel in &check.missing {
                println!("被删除  {rel}");
            }
            for rel in &check.unsealed {
                println!("未封存  {rel}");
            }
            if !check.intact() {
                println!("已锁定的验收标准被改动");
                return Ok(ExitCode::from(1));
            }
            println!("已锁定的文件完好（证据文件 {} 个，未封存 {} 个）", check.sealed, check.unsealed.len());
        }
        Command::Status => print_summary(&report::summarize(&project)?),
        Command::Report { gate } => {
            let summary = report::write(&project)?;
            events::record(&project, "report", format!("报告：{}", summary.verdict.label()), summary.blockers.join("；"));
            println!("已生成 validation/REPORT.md");
            println!("结论：{}", summary.verdict.label());
            for blocker in &summary.blockers {
                println!("  - {blocker}");
            }
            let pending = summary.reference_issues_pending();
            let advice_open = summary.advice.iter().filter(|advice| advice.open()).count();
            if pending > 0 || advice_open > 0 {
                println!("一致之后由研究者决定：参考软件自身的问题 {pending} 条待决定，建议 {advice_open} 条待决定");
            }
            if gate && summary.verdict != Verdict::MeetsContract {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Worth { command: None } => {
            let gate = print_worth(&project)?;
            if gate.blocks() || matches!(gate, Gate::NotAssessed) {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Worth {
            command: Some(WorthCommand::Set { maintenance, maintenance_evidence, efficiency, efficiency_evidence, alternative, note }),
        } => {
            let recorded = worth::set(
                &project,
                worth::Worth {
                    maintenance: worth::Maintenance::parse(&maintenance)?,
                    maintenance_evidence,
                    efficiency: worth::Efficiency::parse(&efficiency)?,
                    efficiency_evidence,
                    alternatives: alternative,
                    note,
                    by: actor_label(&events::current_actor(&project)),
                    at: String::new(),
                },
            )?;
            events::record(
                &project,
                "worth",
                format!("重写的价值：{}", recorded.value().label()),
                recorded.because(),
            );
            let gate = print_worth(&project)?;
            if gate.blocks() {
                println!("流程在这里停下：不要起草契约，生成报告（veriport report）并把这个判断告诉用户。");
                return Ok(ExitCode::from(1));
            }
        }
        Command::Thickness { against } => {
            let mut columns = vec![(project.root.clone(), report::summarize(&project)?)];
            for dir in against {
                let other = Project::discover(&dir)?;
                columns.push((other.root.clone(), report::summarize(&other)?));
            }
            for (index, (root, summary)) in columns.iter().enumerate() {
                let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                println!("[{}] {name}：{}", index + 1, summary.verdict.label());
            }
            println!();
            let tables: Vec<_> =
                columns.iter().map(|(_, summary)| summary.thickness.rows(&summary.acceptance.thickness)).collect();
            for row in 0..tables[0].len().min(tables.iter().map(Vec::len).min().unwrap_or(0)) {
                println!("{}", tables[0][row].0);
                for (index, table) in tables.iter().enumerate() {
                    let (_, value, floor) = &table[row];
                    let floor = if floor == "—" { String::new() } else { format!("（契约下限 {floor}）") };
                    println!("  [{}] {value}{floor}", index + 1);
                }
            }
            let (_, own) = &columns[0];
            let short = own.thickness.shortfalls(&own.acceptance.thickness);
            println!();
            if own.acceptance.thickness.is_empty() {
                println!("契约没有规定下限（acceptance.thickness），这些数字只供比较，不影响结论。");
            } else if short.is_empty() {
                println!("达到了契约规定的下限。");
            } else {
                for line in &short {
                    println!("低于契约下限：{line}");
                }
                return Ok(ExitCode::from(1));
            }
        }
        Command::Corpus { command } => {
            let library = corpus::library_dir();
            let pairs = |map: &[String]| -> Result<Vec<(String, String)>> {
                map.iter()
                    .map(|pair| match pair.split_once('=') {
                        Some((from, to)) if !from.is_empty() && !to.is_empty() => Ok((from.to_string(), to.to_string())),
                        _ => bail!("--map 的写法是 库里的名字=本项目里的名字，收到的是 {pair}"),
                    })
                    .collect()
            };
            let print_unmatched = |entries: &[corpus::Entry]| {
                if entries.is_empty() {
                    return;
                }
                println!("找不到可套用的本地探测，{} 条：", entries.len());
                for entry in entries {
                    println!("  – {}；文件 {}", entry.describe(), entry.files.join("、"));
                }
                println!("  模板是本项目里带 mutate、有参考命令的探测，它要变异的文件得由条目提供。");
                println!("  文件名不同就用 --map 库里的名字=本项目里的名字；没有合适的模板就先写一个探测，再用 --like 指定。");
            };
            let print_shelves = |status: &corpus::Status| {
                if status.other_shelves.is_empty() {
                    return;
                }
                let names: Vec<String> =
                    status.other_shelves.iter().map(|(name, count)| format!("{name}（{count} 条）")).collect();
                println!("库里别的格：{}。是同一个参考软件就加 --shelf <名字>。", names.join("、"));
            };
            match command {
                CorpusCommand::Export { shelf, max_mb } => {
                    let exported = corpus::export(&project, &library, shelf.as_deref(), max_mb * 1024 * 1024)?;
                    for entry in &exported.added {
                        println!("  + {}；文件 {}", entry.describe(), entry.files.join("、"));
                    }
                    for (what, why) in &exported.skipped {
                        println!("  – {what} 没有入库：{why}");
                    }
                    let title = format!("探测库：新入库 {} 条，已在库里 {} 条", exported.added.len(), exported.known);
                    events::record(&project, "corpus", title.as_str(), format!("参考软件 {}", exported.reference));
                    println!("{title}（参考软件 {}，库在 {}）", exported.reference, library.display());
                }
                CorpusCommand::Status { shelf, like, map } => {
                    let options = corpus::Options { shelf, like, map: pairs(&map)?, max_count: 0 };
                    let status = corpus::status(&project, &library, &options)?;
                    println!("探测库 {}，参考软件 {}", status.library.display(), status.reference);
                    println!(
                        "库里 {} 条：已导入 {}，本项目自己的 {}，可以导入 {}，没有模板 {}",
                        status.total,
                        status.imported,
                        status.own,
                        status.ready.len(),
                        status.unmatched.len()
                    );
                    for plan in &status.ready {
                        println!("  → {}；套用 {}", plan.entry.describe(), plan.template);
                    }
                    print_unmatched(&status.unmatched);
                    print_shelves(&status);
                    if status.unexported > 0 {
                        println!("本项目还有 {} 条输入没有入库（veriport corpus export）", status.unexported);
                    }
                    if !status.ready.is_empty() {
                        println!("有可以导入的条目：veriport corpus import");
                        return Ok(ExitCode::from(1));
                    }
                }
                CorpusCommand::Import { shelf, like, map, max_count } => {
                    let options = corpus::Options { shelf, like, map: pairs(&map)?, max_count };
                    let imported = corpus::import(&project, &library, &options)?;
                    let Some(file) = &imported.file else {
                        println!("没有可以导入的条目（库里 {} 条，已导入 {}，本项目自己的 {}）", imported.status.total, imported.status.imported, imported.status.own);
                        print_unmatched(&imported.status.unmatched);
                        print_shelves(&imported.status);
                        return Ok(ExitCode::SUCCESS);
                    };
                    let mut all = Vec::new();
                    for (plan, ids) in imported.status.ready.iter().zip(&imported.probes) {
                        println!("  + {} ← {}；套用 {}", ids.join("、"), plan.entry.describe(), plan.template);
                        all.extend(ids.iter().cloned());
                    }
                    print_unmatched(&imported.status.unmatched);
                    let title = format!("从探测库导入 {} 条输入，生成 {} 个探测", imported.probes.len(), all.len());
                    events::record(&project, "corpus", title.as_str(), file.as_str());
                    println!("{title}，写在 {file}，输入在 {}/", corpus::FIXTURES_DIR);
                    println!("下一步：veriport crosscheck --dry-run 试跑（参考命令找不到、输出一个都没生成的要先修），然后 veriport seal 封存，再 veriport crosscheck。");
                }
            }
        }
        Command::Finding { command } => match command {
            FindingCommand::New { title, class } => {
                let class = Class::parse(&class).with_context(|| format!("未知类别 {class}"))?;
                let path = findings::create(&project, &title, class)?;
                let rel = path.strip_prefix(&project.root).unwrap_or(&path);
                let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                events::record(&project, "finding", format!("新建发现 {id}（{}）", class.label()), title.as_str());
                println!("{}", rel.display());
            }
            FindingCommand::List => {
                for finding in findings::load_all(&project)? {
                    println!(
                        "{:<6} {:<14} {:<8} {:<6} {}",
                        finding.id,
                        finding.class.label(),
                        finding.severity,
                        finding.status.label(),
                        finding.title
                    );
                    for problem in &finding.problems {
                        println!("       ! {problem}");
                    }
                    if let Some(ruling) = finding.ruling.as_ref().filter(|_| finding.problems.is_empty()) {
                        println!("       研究者 {} 裁决：{}（{}）", ruling.by, ruling.decision, ruling.at);
                    }
                }
            }
        },
        Command::Milestone { id, status } => {
            project.set_milestone(&id, &status)?;
            events::record(&project, "milestone", format!("里程碑 {id} → {}", status_label(&status)), "");
            println!("{id} → {}", status_label(&status));
        }
        Command::Tick => {
            let mut state = project.state()?;
            state.iteration += 1;
            project.save_state(&state)?;
            events::record(&project, "tick", format!("进入第 {} 轮", state.iteration), "");
            println!("第 {} 轮", state.iteration);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    veriport_core::quiet_on_closed_pipe();
    let cli = Cli::parse();
    if matches!(cli.command, Command::Guard) {
        return guard_hook();
    }
    match run(cli) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("错误：{error:#}");
            ExitCode::from(1)
        }
    }
}
