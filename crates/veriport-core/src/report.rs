//! 验收报告。结论只由评估证明、发现记录和锁的状态决定，不采信任何 Agent 的自述。

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;

use anyhow::{Context, Result};

use crate::advice::{self, Advice, Effect};
use crate::attest::{self, Environment, Trust, Verified};
use crate::bench;
use crate::checks;
use crate::crosscheck;
use crate::eval::{CheckResult, EvalOutcome, Layer};
use crate::findings::{self, Class, Finding};
use crate::lock::{self, CheckReport};
use crate::project::{Acceptance, Metrics, Milestone, Project, Rationale, REPORT};
use crate::worth::{self, Gate, Worth};
use crate::refissue::{self, Issue};
use crate::rulings::{self, Ruling};
use crate::thickness::{self, Thickness};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// 没有任何阻碍项。是否发布仍由研究者决定。
    MeetsContract,
    NotMet,
    /// 已锁定的验收标准被改动，其余数字不再可信。
    Tampered,
    NotApproved,
    /// 画像判断不建议重写，研究者还没有决定是否继续。
    NotRecommended,
    /// 研究者决定不重写。
    Declined,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::MeetsContract => t!("meets the contract, pending researcher review", "满足契约，待研究者审查"),
            Verdict::NotMet => t!("not met", "未达标"),
            Verdict::Tampered => t!("not releasable: the acceptance criteria were modified", "不可发布：验收标准被改动"),
            Verdict::NotApproved => t!("contract not approved", "契约尚未批准"),
            Verdict::NotRecommended => t!(
                "not recommended, awaiting the researcher's decision on whether to continue",
                "不建议重写，等研究者决定是否继续"
            ),
            Verdict::Declined => t!("the researcher decided not to rewrite", "研究者决定不重写"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MilestoneRow {
    pub milestone: Milestone,
    pub status: String,
    /// 代码已经审查并合并进主项目，没有正在修的分支。
    pub merged: bool,
}

impl MilestoneRow {
    /// 给人看的状态：合并了还没有通过的单独算一种，不和正在写的混在一起。它只用来显示，不能设定。
    pub fn shown(&self) -> &str {
        if self.merged && self.status == "in_progress" { "merged" } else { &self.status }
    }

    pub fn label(&self) -> &'static str {
        status_label(self.shown())
    }
}

/// 报告采信的那一次评估。
#[derive(Debug, Clone)]
pub struct Evaluation {
    pub evaluated_at: String,
    pub snapshot: crate::proof::Snapshot,
    pub trust: Trust,
    pub environment: Environment,
    /// 评估之后代码又有改动，结果已经不代表当前代码。
    pub stale: bool,
    pub evidence_sealed: usize,
    pub outcome: EvalOutcome,
    /// 没通过的检查：真正算失败的，和研究者接受了的。
    pub judged: crate::accepted::Judged,
}

impl Evaluation {
    /// 这次评估是在什么环境里做的。
    pub fn kind(&self) -> String {
        let env = &self.environment;
        match (self.trust, env.remote) {
            (Trust::Independent, true) => tf!(
                "independent evaluation, server {}, sandbox {}",
                "独立评估，服务器 {}，沙箱 {}",
                env.host,
                env.sandbox
            ),
            (Trust::Independent, false) => tf!(
                "independent evaluation, isolated directory on this machine, sandbox {}",
                "独立评估，本机隔离目录，沙箱 {}",
                env.sandbox
            ),
            (Trust::Local, _) if env.submitted => t!(
                "the evaluator's public key is not on the trusted list, so this counts as a local evaluation",
                "评估方的公钥不在受信任列表里，按本地评估计"
            )
            .to_string(),
            (Trust::Local, _) => tf!("local evaluation, unsigned, sandbox {}", "本地评估，未签名，沙箱 {}", env.sandbox),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Summary {
    pub request: String,
    pub reference: String,
    pub target: String,
    pub verdict: Verdict,
    /// 阻碍“满足契约”的全部原因。
    pub blockers: Vec<String>,
    pub check: CheckReport,
    pub milestones: Vec<MilestoneRow>,
    pub milestones_passed: usize,
    pub findings: Vec<Finding>,
    pub open_bugs: usize,
    pub fixed_bugs: usize,
    pub untriaged: usize,
    pub metrics: Metrics,
    pub evaluation: Option<Evaluation>,
    /// 采信的交叉检验记录，以及它是否已经过期（代码在那之后有改动）。
    pub crosscheck: Option<(crosscheck::Record, bool)>,
    pub acceptance: Acceptance,
    /// 契约里比默认宽松的设置。不影响结论，但必须让看报告的人知道。
    pub relaxed: Vec<crate::relaxed::Relaxed>,
    /// 契约写明的性能条件。
    pub performance: crate::project::Performance,
    /// 性能证据：`veriport bench` 的记录。不影响结论。
    pub bench: Option<bench::Evidence>,
    /// 根据性能证据给出的提示。
    pub hints: Vec<String>,
    /// 为什么值得重写（效率、维护）。来自契约。
    pub rationale: Rationale,
    /// 值不值得重写：画像记下的事实。老项目没有这份记录，只有契约里的 `rationale`。
    pub worth: Option<Worth>,
    pub gate: Gate,
    /// 复现之后的建议。不影响结论。
    pub advice: Vec<Advice>,
    /// 参考软件自身的问题：被照原样搬过来的疑似 bug 和假设。不影响结论，等研究者决定。
    pub reference_issues: Vec<Issue>,
    /// 上面这些问题里，说参考结果是错的、却没有任何科学检验能发现的（编号）。
    pub unexposed_issues: Vec<String>,
    /// `decisions/queue.md` 里还没有研究者决定的事项数。
    pub pending_decisions: usize,
    /// 待裁决队列里研究者已经决定的事项。
    pub decided_questions: Vec<Ruling>,
    /// 验收清单的厚度。
    pub thickness: Thickness,
    pub options_total: u64,
    pub excluded: Vec<String>,
    pub iteration: u64,
}

impl Summary {
    pub fn science_text(&self) -> String {
        let results = self.evaluation.as_ref()
            .filter(|e| !e.stale && self.check.intact() && self.check.unsealed.is_empty())
            .map_or(&[][..], |e| e.outcome.results.as_slice());
        let mut text = crate::science::summary(results);
        // 参考软件“通过”了检验，而登记里写着它算错了：不说明的话，这个通过会让人误以为没有问题。
        if !self.unexposed_issues.is_empty() && results.iter().any(|result| result.science.is_some()) {
            text.push_str(&tf!(
                " · not exposed by any check: {}",
                " · 已登记为影响结果、但没有检验能发现：{}",
                self.unexposed_issues.join(t!(", ", "、"))
            ));
        }
        text
    }

    /// 某一类别下计入报告的发现（已按严重程度排序）。
    pub fn in_class(&self, class: Class) -> Vec<&Finding> {
        self.findings.iter().filter(|f| f.class == class).collect()
    }

    pub fn open_in_class(&self, class: Class) -> usize {
        self.findings.iter().filter(|f| f.class == class && f.is_open()).count()
    }

    /// 采信的那次评估里，一个里程碑的检查通过了几项、一共几项。研究者接受的算通过。
    pub fn checks_of(&self, milestone: &str) -> Option<(usize, usize)> {
        let evaluation = self.evaluation.as_ref()?;
        let total = evaluation.outcome.results.iter().filter(|result| result.milestone == milestone).count();
        let failed = evaluation.judged.failed.iter().filter(|result| result.milestone == milestone).count();
        (total > 0).then(|| (total.saturating_sub(failed), total))
    }

    /// 标题里用的参考软件名，见 [`shorten_commits`]。
    pub fn short_reference(&self) -> String {
        shorten_commits(&self.reference)
    }

    pub fn concordance_text(&self) -> String {
        self.metrics.holdout_concordance.map_or(t!("not measured", "未测量").to_string(), percent)
    }

    pub fn coverage_text(&self) -> String {
        match (self.metrics.options_supported, self.options_total) {
            (Some(done), total) if total > 0 => {
                tf!("{done} / {total} ({:.1}%)", "{done} / {total}（{:.1}%）", done as f64 / total as f64 * 100.0)
            }
            (Some(done), _) => tf!("{done} / total unknown", "{done} / 总数未知"),
            (None, _) => t!("not measured", "未测量").to_string(),
        }
    }

    /// 文件里归为“可接受”或“参考实现的缺陷”、但还没有研究者裁决的发现。
    pub fn awaiting_ruling(&self) -> Vec<&Finding> {
        self.findings.iter().filter(|finding| finding.awaits_ruling()).collect()
    }

    /// 参考软件自身的问题里，还等着研究者决定的条数。
    pub fn reference_issues_pending(&self) -> usize {
        self.reference_issues.iter().filter(|issue| issue.pending()).count()
    }

    pub fn reference_issues_text(&self) -> String {
        if self.reference_issues.is_empty() {
            t!("none recorded yet", "还没有记录").to_string()
        } else {
            tf!(
                "{} recorded, {} awaiting the researcher's decision",
                "{} 条，待研究者决定 {} 条",
                self.reference_issues.len(),
                self.reference_issues_pending()
            )
        }
    }

    pub fn crosscheck_text(&self) -> String {
        match &self.crosscheck {
            None => t!("not done", "未做").to_string(),
            Some((record, stale)) => {
                let against = if record.peer.is_some() {
                    t!("against the shadow implementation", "与对照实现比")
                } else {
                    t!("against the reference software", "与参考软件比")
                };
                let outcome = match record.disagreements() {
                    0 => t!("no disagreement", "没有分歧").to_string(),
                    count => tf!("{count} with a disagreement", "{count} 份有分歧"),
                };
                let stale = if *stale { t!("; the code has changed since then", "；代码在那之后有改动") } else { "" };
                tf!("{} inputs, {against}, {outcome}{stale}", "{} 份输入，{against}，{outcome}{stale}", record.inputs())
            }
        }
    }

    pub fn time_text(&self) -> String {
        self.metrics.time_ratio.map_or(t!("not measured", "未测量").to_string(), ratio)
    }

    pub fn memory_text(&self) -> String {
        self.metrics.memory_ratio.map_or(t!("not measured", "未测量").to_string(), ratio)
    }
}

pub fn percent(value: f64) -> String {
    format!("{:.4}%", value * 100.0)
}

pub fn ratio(value: f64) -> String {
    // 比参考软件快上百倍时，两位小数只会显示 0.00，看不出差别。
    if value > 0.0 && value < 0.095 {
        let digits = (-value.log10().floor()) as usize + 1;
        format!("{value:.digits$}×")
    } else {
        format!("{value:.2}×")
    }
}

/// 计时的用例太短时，返回参考软件一共用了几秒。几毫秒的命令，外面多包一层 shell 就能改变快慢的结论。
/// 旧的评估证明没有记这一项，照原来的规则判。
fn too_brief(metrics: &Metrics) -> Option<f64> {
    metrics.reference_seconds.filter(|seconds| *seconds < crate::eval::SHORT_SECONDS)
}

pub fn summarize(project: &Project) -> Result<Summary> {
    summarize_with(project, lock::check(project)?)
}

/// 在全部通过校验的证明里选出报告采信的一份：优先选针对当前代码的，
/// 其中独立评估优先于本地评估，同类取最新。没有针对当前代码的，取最新的一份并标为过期。
fn pick(verified: Vec<Verified>, current: &str, rollback: Option<&crate::history::Mark>, waivers: &crate::accepted::Waivers) -> Option<Evaluation> {
    // 退回之前做的评估不算当前代码的结果，哪怕代码的内容一样。
    let covers = |item: &Verified| item.body.candidate == current && !rollback.is_some_and(|mark| mark.voids(current, &item.body.evaluated_at));
    let key = |item: &Verified| (covers(item), item.trust, item.body.evaluated_at.clone());
    let fresh = verified.iter().any(covers);
    let best = verified
        .into_iter()
        .filter(|item| !fresh || covers(item))
        .max_by(|a, b| {
            if fresh { key(a).cmp(&key(b)) } else { a.body.evaluated_at.cmp(&b.body.evaluated_at) }
        })?;
    Some(Evaluation {
        evaluated_at: best.body.evaluated_at,
        snapshot: best.body.snapshot,
        trust: best.trust,
        environment: best.body.environment,
        stale: !fresh,
        evidence_sealed: best.body.evidence_sealed,
        judged: waivers.judge(&best.body.outcome),
        outcome: best.body.outcome,
    })
}

/// 用已有的锁校验结果生成汇总。校验要对全部证据文件算哈希，数据量大时较慢，
/// 界面定时刷新时复用上一次的结果，只重读契约、状态、评估证明和发现记录。
pub fn summarize_with(project: &Project, check: CheckReport) -> Result<Summary> {
    let contract = project.contract()?;
    let options_supported = project.metrics()?.options_supported;

    let (manifest, checks_error) = match checks::load(&project.root) {
        Ok(loaded) => (loaded, None),
        Err(error) => (checks::Checks::default(), Some(format!("{error:#}"))),
    };
    let sources = manifest.candidate.sources.clone();
    let current = attest::candidate_hash(&project.root, &sources)?;
    let contract_hash = attest::contract_hash(project)?;
    let (verified, mut rejected) = attest::load_all(project)?;
    let waivers = crate::accepted::load_with(project, &verified)?;
    let (same_contract, other): (Vec<Verified>, Vec<Verified>) =
        verified.into_iter().partition(|item| item.body.contract == contract_hash);
    if !other.is_empty() {
        rejected.push(tf!("attestations for a different contract: {}", "{} 份证明针对的是另一份契约", other.len()));
    }
    let state = project.state()?;
    let rollback = state.rollback.as_ref().filter(|mark| mark.candidate == current);
    let (applicable, outdated): (Vec<_>,Vec<_>) = same_contract.into_iter().partition(|item|
        item.body.candidate != current || crate::proof::applicable(project,&item.body,item.trust).is_ok());
    let scope_problem=outdated.last().and_then(|item|crate::proof::applicable(project,&item.body,item.trust).err());
    let mut evaluation = pick(applicable, &current, rollback, &waivers);
    if evaluation.as_ref().is_none_or(|e|e.stale) && !outdated.is_empty() {
        evaluation=pick(outdated,&current,rollback,&waivers);
        if let Some(e)=&mut evaluation {e.stale=true;}
    }
    let measured = evaluation.as_ref().filter(|e| !e.stale).map(|e| e.outcome.metrics.clone());
    let metrics = Metrics {
        holdout_concordance: measured.as_ref().and_then(|m| m.holdout_concordance),
        holdout_records: measured.as_ref().map(|m| m.holdout_records),
        options_supported,
        time_ratio: measured.as_ref().and_then(|m| m.time_ratio),
        memory_ratio: measured.as_ref().and_then(|m| m.memory_ratio),
        reference_seconds: measured.as_ref().and_then(|m| m.reference_seconds),
    };
    let findings = findings::load_all(project)?;
    let acceptance = contract.acceptance.clone();

    // 登记读不懂时只是不标“已合并”，不影响结论。
    let branches = crate::branches::load(project).unwrap_or_default();
    let milestones: Vec<MilestoneRow> = project
        .milestones()?
        .into_iter()
        .map(|milestone| {
            let status = state
                .milestones
                .get(&milestone.id)
                .cloned()
                .unwrap_or_else(|| "pending".to_string());
            let merged = branches.get(&milestone.id).is_some_and(|branch| branch.is_merged() && !branch.is_open());
            MilestoneRow { milestone, status, merged }
        })
        .collect();
    let milestones_passed = milestones.iter().filter(|row| row.status == "passed").count();

    let count = |class: Class, open: bool| {
        findings.iter().filter(|f| f.class == class && f.is_open() == open).count()
    };
    let open_bugs = count(Class::Bug, true);
    let fixed_bugs = count(Class::Bug, false);
    let untriaged = count(Class::Untriaged, true);

    let crosscheck = crosscheck::current(project, &current, &contract_hash);
    let mut blockers = Vec::new();
    let reference_issues = refissue::load_all(project).unwrap_or_default();
    let unexposed = {
        let measured = evaluation.iter().flat_map(|evaluation| &evaluation.outcome.results).filter_map(|result| {
            let evidence = result.science.as_ref()?;
            let case = manifest.cases.iter().find(|case| case.id == result.case)?;
            let rule = case.science.iter().find(|rule| rule.name() == result.name)?;
            Some((rule, evidence.reference_passed))
        });
        crate::science::unexposed(&reference_issues, &measured.collect::<Vec<_>>())
    };
    let unexposed_issues: Vec<String> = unexposed.iter().map(|issue| issue.id.clone()).collect();
    // 研究者决定过的不再挡：有的问题确实没有办法用数值检验。
    // 与文档矛盾的不看 require_science：关掉开关不能让它从结论里消失。
    let undecided: Vec<&str> = unexposed
        .iter()
        .filter(|issue| issue.pending() && (acceptance.require_science || crate::science::needs_control(issue)))
        .map(|issue| issue.id.as_str())
        .collect();
    if evaluation.is_some() && !undecided.is_empty() {
        blockers.push(tf!(
            "Recorded as wrong results of the reference software, but not exposed by any scientific check: {}",
            "已登记为参考软件算错了，但没有科学检验能发现：{}",
            undecided.join(t!(", ", "、"))
        ));
    }
    if acceptance.require_science && manifest.cases.iter().all(|case| case.science.is_empty()) {
        blockers.push(t!("The contract requires an independent scientific check", "契约要求至少一项独立科学检验").into());
    } else if acceptance.require_science && manifest.cases.iter().flat_map(|case| &case.science).all(|rule| rule.basis.is_none()) {
        blockers.push(
            t!(
                "No scientific check quotes an original definition, so correctness is unknown. The contract requires an independent scientific check",
                "没有一项科学检验引用了原始定义，正确性未知。契约要求至少一项独立科学检验"
            )
            .into(),
        );
    }
    let worth = worth::load(project)?;
    let gate = worth::gate(project)?;
    match (&gate, &worth) {
        (Gate::Hold, Some(worth)) => {
            blockers.push(tf!(
                "The profile judges the rewrite not recommended ({}); awaiting the researcher's decision on whether to continue: veriport decide W",
                "画像判断不建议重写（{}），等研究者决定是否继续：veriport decide W",
                worth.because()
            ))
        }
        (Gate::Stopped(ruling), _) => {
            blockers.push(tf!("Researcher {} decided not to rewrite", "研究者 {} 决定不重写", ruling.by))
        }
        _ => {}
    }
    if check.approved.is_none() {
        blockers.push(t!("The contract is not approved yet", "契约尚未批准").to_string());
    }
    if !check.intact() {
        let changed: Vec<&str> = check.modified.iter().chain(&check.missing).map(String::as_str).collect();
        blockers.push(tf!(
            "Locked files were modified or deleted: {}",
            "已锁定的文件被修改或删除：{}",
            changed.join(t!(", ", "、"))
        ));
    }
    if !check.unsealed.is_empty() {
        blockers.push(tf!(
            "Acceptance files not sealed yet: {} (run veriport seal)",
            "有 {} 个验收文件尚未封存（运行 veriport seal）",
            check.unsealed.len()
        ));
    }
    if milestones.is_empty() {
        blockers.push(t!("The milestone ladder is empty", "里程碑阶梯为空").to_string());
    } else if milestones_passed < milestones.len() {
        blockers.push(tf!("Milestones passed: {milestones_passed} / {}", "里程碑通过 {milestones_passed} / {}", milestones.len()));
    }
    let budget = contract.budget.max_iterations;
    if budget > 0 && state.iteration >= budget && milestones_passed < milestones.len() {
        blockers.push(tf!(
            "The contract's budget of {budget} iterations is used up, so no new implementation work is started",
            "契约规定的 {budget} 轮已经用完，不再开始新的实现工作"
        ));
    }
    if untriaged > acceptance.max_untriaged {
        blockers.push(tf!(
            "Untriaged differences: {untriaged} (limit {})",
            "未分类的差异 {untriaged} 个（上限 {}）",
            acceptance.max_untriaged
        ));
    }
    if open_bugs > acceptance.max_open_bugs {
        blockers.push(tf!("Open bugs: {open_bugs} (limit {})", "未解决的 bug {open_bugs} 个（上限 {}）", acceptance.max_open_bugs));
    }
    if acceptance.require_crosscheck {
        match &crosscheck {
            None => blockers.push(
                t!("No cross-check result yet (run veriport crosscheck)", "还没有交叉检验结果（运行 veriport crosscheck）").to_string(),
            ),
            Some((_, true)) => blockers.push(
                t!(
                    "The code has changed since the last cross-check, which must be run again",
                    "代码在上一次交叉检验之后有改动，需要重新运行"
                )
                .to_string(),
            ),
            Some(_) => {}
        }
    }
    if let Some(error) = checks_error {
        blockers.push(tf!("The acceptance list cannot be read: {error}", "验证清单无法读取：{error}"));
    }
    let probes = match crosscheck::load(&project.root) {
        Ok(probes) => probes,
        Err(error) => {
            blockers.push(tf!("The probes cannot be read: {error:#}", "探测无法读取：{error:#}"));
            Vec::new()
        }
    };
    let thickness = thickness::measure(
        &manifest,
        &probes,
        evaluation.as_ref().map(|evaluation| &evaluation.outcome),
        crosscheck.as_ref(),
        &findings,
        contract.reference.lines,
    );
    for shortfall in thickness.shortfalls(&acceptance.thickness) {
        blockers.push(tf!("The acceptance list is not thick enough: {shortfall}", "验收清单不够厚：{shortfall}"));
    }
    if !rejected.is_empty() {
        blockers.push(tf!(
            "Some attestations failed verification and were discarded: {}",
            "有评估证明未通过校验，已丢弃：{}",
            rejected.join(t!("; ", "；"))
        ));
    }
    match &evaluation {
        None => blockers.push(
            t!(
                "No evaluation results yet (run veriport eval during development, veriport submit for an independent evaluation)",
                "还没有评估结果（开发中运行 veriport eval，独立评估运行 veriport submit）"
            )
            .to_string(),
        ),
        Some(evaluation) if evaluation.stale && rollback.is_some() => blockers.push(tf!(
            "The code has changed since the last evaluation: it was rolled back to snapshot {}. Run the evaluation again",
            "代码在上一次评估之后有改动：已退回到快照 {}，需要重新评估",
            crate::history::short(&rollback.map(|mark| mark.snapshot.clone()).unwrap_or_default())
        )),
        Some(evaluation) if evaluation.stale && scope_problem.is_some() => blockers.push(tf!(
            "The evaluation snapshot no longer applies ({}). Evaluate again",
            "评估快照不再适用（{}），请重新评估",scope_problem.as_ref().unwrap()
        )),
        Some(evaluation) if evaluation.stale => blockers.push(
            t!(
                "The code has changed since the last evaluation, which must be run again",
                "代码在上一次评估之后有改动，需要重新评估"
            )
            .to_string(),
        ),
        Some(evaluation) => {
            let outcome = &evaluation.outcome;
            if outcome.not_due>0 || (evaluation.trust==Trust::Independent && outcome.holdout_skipped>0) {
                blockers.push(t!("Incomplete evaluation scope or missing holdout data","评估范围不完整或缺少留出数据").to_owned());
            }
            if acceptance.require_independent && evaluation.trust != Trust::Independent {
                blockers.push(
                    t!(
                        "The current code has no result signed by an independent evaluation environment yet (run veriport submit)",
                        "当前代码还没有独立评估环境签名的结果（运行 veriport submit）"
                    )
                    .to_string(),
                );
            }
            if !outcome.build_ok {
                blockers.push(t!("The build failed", "构建失败").to_string());
            }
            let declared = manifest.cases.iter().flat_map(|case| {
                case.science.iter().map(move |rule| (case.id.as_str(), rule.name()))
            }).collect::<std::collections::BTreeSet<_>>();
            let measured = outcome.results.iter()
                .filter(|r| r.layer == Layer::Science && r.science.is_some())
                .map(|r| (r.case.as_str(), r.name.clone())).collect::<std::collections::BTreeSet<_>>();
            if declared != measured {
                blockers.push(t!("Scientific evidence missing. Evaluate again", "科学检验证据不完整，请重新评估").into());
            }
            let failed = evaluation.judged.failed.iter().filter(|r| r.layer != Layer::Science).count();
            let scientific = if acceptance.require_science {
                outcome.results.iter().filter(|r| r.layer == Layer::Science && !r.passed && !r.inherited()).count()
            } else {
                evaluation.judged.failed.iter().filter(|r| r.layer == Layer::Science && !r.inherited()).count()
            };
            if scientific > 0 {
                blockers.push(tf!("Candidate failed {scientific} scientific checks", "移植版有 {scientific} 项科学检验未通过"));
            }
            blockers.extend(inherited_blockers(&evaluation.judged.failed, &reference_issues));
            if failed > 0 {
                blockers.push(tf!("Checks failed in the five-layer validation: {failed}", "五层验证有 {failed} 项检查未通过"));
            }
            if outcome.build_ok {
                let empty: Vec<&str> = Layer::REQUIRED
                    .into_iter()
                    .filter(|layer| outcome.tally(*layer).1 == 0)
                    .map(Layer::label)
                    .collect();
                if !empty.is_empty() {
                    blockers.push(tf!(
                        "These layers of the five-layer validation have no checks at all: {}",
                        "五层验证中这些层次没有任何检查：{}",
                        empty.join(t!(", ", "、"))
                    ));
                }
            }
            match metrics.holdout_concordance {
                None => {}
                Some(value) if value < acceptance.holdout_concordance => blockers.push(tf!(
                    "Holdout concordance is {}, below the required {}",
                    "留出数据一致率 {}，低于要求的 {}",
                    percent(value),
                    percent(acceptance.holdout_concordance)
                )),
                Some(_) => {}
            }
            let brief = too_brief(&metrics);
            blockers.extend(brief.map(|seconds| tf!(
                "Run time cannot be judged: the timed cases take the reference software {seconds:.2} s in total, which mostly compares how fast the programs start. Add a case with reference_run that processes enough data",
                "用时还不能判定：计时的用例里参考软件一共只跑了 {seconds:.2} 秒，比的主要是启动快慢。需要补一个数据量足够、填写了 reference_run 的用例"
            )));
            for (name, measured, limit) in [
                (t!("Run time", "用时"), metrics.time_ratio, if brief.is_some() { f64::INFINITY } else { acceptance.time_ratio }),
                (t!("Peak memory", "峰值内存"), metrics.memory_ratio, acceptance.memory_ratio),
            ] {
                match measured {
                    None => blockers.push(tf!(
                        "{name} has not been measured (the cases need reference_run filled in)",
                        "缺少{name}测量（用例需要填写 reference_run）"
                    )),
                    Some(value) if value > limit => blockers.push(tf!(
                        "{name} is {} that of the reference software, above the limit of {}",
                        "{name}为参考软件的 {}，高于上限 {}",
                        ratio(value),
                        ratio(limit)
                    )),
                    Some(_) => {}
                }
            }
        }
    }

    for (id,rows) in rulings::duplicates(project){
        blockers.push(tf!("Duplicate question {id} ({} rows). Review the queue before answering","待裁决编号 {id} 重复（{} 行），请先核对原问题",rows.len()));
    }
    let verdict = if !check.intact() {
        Verdict::Tampered
    } else if matches!(gate, Gate::Stopped(_)) {
        Verdict::Declined
    } else if matches!(gate, Gate::Hold) {
        Verdict::NotRecommended
    } else if check.approved.is_none() {
        Verdict::NotApproved
    } else if blockers.is_empty() {
        Verdict::MeetsContract
    } else {
        Verdict::NotMet
    };

    let reference = match (contract.reference.name.as_str(), contract.reference.version.as_str()) {
        ("", _) => t!("(not filled in)", "（未填写）").to_string(),
        (name, "") => name.to_string(),
        (name, version) => format!("{name} {version}"),
    };

    let bench = bench::evidence(project, &current);
    let hints = bench::hints(bench.as_ref(), &contract, metrics.time_ratio);
    let advice = advice::load_all(project).unwrap_or_default();
    // 待裁决事项只有研究者用 veriport decide 记下决定才算处理过；写在文件里的不算。
    let decided = rulings::load(project);
    let questions: Vec<_> = rulings::decision_rows(project).into_iter().map(|(id, _)| id).collect();
    let decided_questions: Vec<Ruling> = questions.iter().filter_map(|id| decided.get(id).cloned()).collect();
    let pending_decisions = questions.len() - decided_questions.len();

    Ok(Summary {
        request: contract.request,
        reference,
        target: match contract.target_label {
            s if s.is_empty() || s.eq_ignore_ascii_case("rust") => "Rust".into(),
            other => other,
        },
        verdict,
        blockers,
        check,
        milestones,
        milestones_passed,
        findings,
        open_bugs,
        fixed_bugs,
        untriaged,
        metrics,
        evaluation,
        crosscheck,
        acceptance,
        relaxed: crate::relaxed::list(project)?,
        performance: contract.performance.clone(),
        bench,
        hints,
        rationale: contract.rationale.clone(),
        worth,
        gate,
        advice,
        reference_issues,
        unexposed_issues,
        pending_decisions,
        decided_questions,
        thickness,
        options_total: contract.scope.options_total,
        excluded: contract.scope.excluded,
        iteration: state.iteration,
    })
}

/// 移植版照原样复现的参考软件错误：没有裁决的等研究者，决定改正而还没改的另外说明。
fn inherited_blockers(failed: &[CheckResult], issues: &[Issue]) -> Vec<String> {
    let (mut waiting, mut to_fix) = (BTreeSet::new(), BTreeSet::new());
    let (mut waits, mut unnamed) = (0, 0);
    for result in failed.iter().filter(|result| result.inherited()) {
        let named: Vec<&Issue> = result.science.iter().flat_map(|e| &e.issues).filter_map(|id| issues.iter().find(|issue| issue.id == *id)).collect();
        to_fix.extend(named.iter().filter(|issue| issue.decision == "fix").map(|issue| issue.id.as_str()));
        let pending: Vec<&str> = named.iter().filter(|issue| issue.pending()).map(|issue| issue.id.as_str()).collect();
        waits += usize::from(!pending.is_empty() || named.is_empty());
        unnamed += usize::from(named.is_empty());
        waiting.extend(pending);
    }
    let list = |ids: BTreeSet<&str>| ids.into_iter().collect::<Vec<_>>().join(t!(", ", "、"));
    let mut blockers = Vec::new();
    if waits > 0 {
        let mut text = tf!(
            "Awaiting the researcher's ruling: {waits} scientific checks fail because the port reproduces an error of the reference software",
            "等研究者裁决：{waits} 项科学检验没有通过，因为移植版照原样复现了参考软件的错误"
        );
        if !waiting.is_empty() {
            text.push_str(&tf!(" ({})", "（{}）", list(waiting)));
        }
        if unnamed > 0 {
            text.push_str(&tf!("; {unnamed} of them name no recorded issue, see the findings", "；其中 {unnamed} 项没有写明对应的问题，见发现记录"));
        }
        blockers.push(text);
    }
    if !to_fix.is_empty() {
        blockers.push(tf!(
            "The researcher decided to fix {}, but the port still reproduces the error",
            "研究者决定改正 {}，但移植版仍在复现这个错误",
            list(to_fix)
        ));
    }
    blockers
}

fn cell(text: &str) -> String {
    let text = text.replace('|', "\\|").replace('\n', " ");
    if text.trim().is_empty() { "—".to_string() } else { text }
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "passed" => t!("passed", "通过"),
        "in_progress" => t!("in progress", "进行中"),
        "merged" => t!("merged, to be accepted", "已合并，待验收"),
        "blocked" => t!("blocked", "受阻"),
        _ => t!("not started", "未开始"),
    }
}

pub fn layer_note(layer: Layer) -> &'static str {
    match layer {
        Layer::Unit => t!("Do the functions behave as expected?", "函数是否符合预期"),
        Layer::Differential => t!(
            "Are the reference software's outputs and per-stage record counts reproduced?",
            "是否复现参考软件的输出和各阶段记录数"
        ),
        Layer::Property => t!(
            "Do properties such as determinism, thread independence and conservation of record counts always hold?",
            "是否始终满足确定性、线程无关、记录数守恒等性质"
        ),
        Layer::Metamorphic => t!(
            "Does the output change as expected when the input is transformed in a specific way?",
            "输入做特定变换后，输出是否按预期变化"
        ),
        Layer::Holdout => t!("Does it generalize to data not seen during development?", "能否泛化到开发过程中没见过的数据"),
        Layer::Science => t!("Does it match independently specified controls?", "是否符合独立标准"),
    }
}

fn class_note(class: Class) -> &'static str {
    match class {
        Class::Bug => t!(
            "Behavior within scope differs from the reference result, and there is no explanation.",
            "范围内的行为与参考结果不一致，且没有解释。"
        ),
        Class::Untriaged => t!(
            "A difference was found, but its cause has not been located yet. As long as this section is not empty, the port cannot be released.",
            "发现了差异，但还没有定位原因。只要这一节不为空，就不能发布。"
        ),
        Class::ReferenceDefect => t!(
            "The reference software's behavior contradicts its own documentation or paper; the researcher rules on how to handle it.",
            "参考软件的行为与它自己的文档或论文矛盾，由研究者裁决如何处理。"
        ),
        Class::Acceptable => t!(
            "Two runs of the reference software itself disagree as well, or the researcher ruled the difference acceptable. Every entry comes with evidence.",
            "参考软件自身两次运行也不一致，或研究者裁决可以接受。每条都附证据。"
        ),
        Class::Optimization => t!(
            "The result is correct, but speed or memory does not reach the contract's target.",
            "结果正确，但速度或内存未达到契约目标。"
        ),
        Class::Uncovered => t!("Features within the contract's scope that are not implemented yet.", "契约范围内尚未实现的功能。"),
    }
}

/// A label that opens a heading or a sentence of the report starts with a capital letter in English.
/// Chinese text is returned unchanged.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub fn render(summary: &Summary) -> String {
    let mut out = String::new();
    let s = summary;
    // 向 String 写入不会失败，统一忽略返回值。
    let _ = writeln!(out, "{}", tf!("# Acceptance report: {} → {}\n", "# 验收报告：{} → {}\n", s.reference, s.target));
    if !s.request.is_empty() {
        let _ = writeln!(out, "> {}\n", s.request);
    if let Some(worth) = &s.worth {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "Whether to rewrite: {} ({}).\n\n- Maintenance: {}. {}\n- Efficiency: {}. {}",
                "值不值得重写（{}：{}）：\n\n- 维护：{}。{}\n- 效率：{}。{}",
                worth.value().label(),
                worth.because(),
                worth.maintenance.label(),
                worth.maintenance_evidence,
                worth.efficiency.label(),
                worth.efficiency_evidence
            )
        );
        for alternative in &worth.alternatives {
            let _ = writeln!(out, "{}", tf!("- Existing faster implementation: {alternative}", "- 现成的更快实现：{alternative}"));
        }
        if !worth.note.is_empty() {
            let _ = writeln!(out, "{}", tf!("- Note: {}", "- 备注：{}", worth.note));
        }
        let _ = writeln!(out);
        match &s.gate {
            Gate::Hold => {
                let _ = writeln!(
                    out,
                    "{}",
                    tf!(
                        "The process stops here; none of the work that follows the drafting of the contract has been done. The tool derives this conclusion from the facts above: software is worth rewriting when it is inefficient or when nobody maintains it. {}.\n",
                        "流程停在这里，没有起草契约之后的任何工作。这个结论由工具按上面的事实推出：值得重写的是效率低的，或者没人维护的。{}。\n",
                        worth::how_to_decide()
                    )
                );
            }
            Gate::Proceed(ruling) | Gate::Stopped(ruling) => {
                let _ = writeln!(
                    out,
                    "{}",
                    tf!(
                        "{} ({}){}\n",
                        "{}（{}）{}\n",
                        capitalized(&s.gate.label()),
                        ruling.at,
                        if ruling.note.is_empty() { String::new() } else { tf!(": {}", "：{}", ruling.note) }
                    )
                );
            }
            Gate::Go | Gate::NotAssessed => {}
        }
    } else if s.rationale.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            t!(
                "Why rewrite: not assessed (where the reference software is inefficient and how well it is maintained; veriport worth set).\n",
                "为什么重写：没有评估（参考软件效率低在哪、维护状况如何；veriport worth set）。\n"
            )
        );
    } else {
        let or_blank = |text: &str| if text.is_empty() { t!("not stated", "未写明").to_string() } else { text.to_string() };
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "Why rewrite ({}):\n\n- Efficiency: {}\n- Maintenance: {}\n",
                "为什么重写（{}）：\n\n- 效率：{}\n- 维护：{}\n",
                s.rationale.value_label(),
                or_blank(&s.rationale.efficiency),
                or_blank(&s.rationale.maintenance)
            )
        );
    }
    }
    let _ = writeln!(out, "{}", tf!("**Verdict: {}**\n", "**结论：{}**\n", s.verdict.label()));
    let _ = writeln!(out, "**{}**\n", s.science_text());
    if !s.relaxed.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "**The contract is looser than VeriPort's default in {} settings.** The reasons are those of the agent that drafted it; check them:\n",
                "**契约有 {} 处比 VeriPort 的默认值宽松。**理由是起草契约的 Agent 写的，请核对：\n",
                s.relaxed.len()
            )
        );
        for relaxed in &s.relaxed {
            let _ = writeln!(out, "- {}", relaxed.text());
        }
        out.push('\n');
    }
    if let Some(evaluation) = s.evaluation.as_ref().filter(|e| !e.stale && s.check.intact() && s.check.unsealed.is_empty()) {
        let (matched, total) = evaluation.outcome.tally(Layer::Differential);
        let _ = writeln!(out, "{}\n", tf!("Development differential checks passed {matched}/{total}", "开发集差分检查通过 {matched}/{total}"));
        for r in &evaluation.outcome.results {
            if let Some(evidence) = &r.science {
                let status = |ok| if ok { t!("pass", "通过") } else { t!("fail", "未通过") };
                let reference = status(evidence.reference_passed);
                let candidate = status(r.passed);
                let source = evidence.source.replace(['\r','\n'], " ");
                let _ = writeln!(out, "- `{} / {}` · {} · {}\n",r.case,r.name,
                    tf!("reference {reference}, candidate {candidate}", "参考软件{reference}，移植版{candidate}"), source);
                let _ = writeln!(out, "  {}\n", match &evidence.basis {
                    Some(basis) => tf!("Definition quoted from {}: \"{}\"", "定义引自 {}：“{}”", basis.file, basis.quote.split_whitespace().collect::<Vec<_>>().join(" ")),
                    None => t!("No original definition is quoted: check the source yourself", "没有引用原始定义：出处请自行核对").to_string(),
                });
                if !r.detail.is_empty() {
                    let _ = writeln!(out, "  {}\n", r.detail);
                }
            }
        }
    }
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "Agreement with the reference measures fidelity. Scientific checks cover only the declared controls. Review any reference failures and the cited sources before accepting a correction. {}\n",
            "差分检查衡量移植一致性。科学检验仅覆盖已声明的对照。参考软件未通过时，请核实独立依据并由研究者裁决是否修正。{}\n",
            match s.reference_issues_pending() {
                0 => String::new(),
                pending => tf!(
                    "**Issues in the reference software itself that are awaiting the researcher's decision: {pending}.**",
                    "**其中有 {pending} 条参考软件自身的问题等研究者决定。**"
                ),
            }
        )
    );

    let _ = writeln!(
        out,
        "{}",
        tf!(
            "How much weight this verdict carries depends on how thick the acceptance list is: {}{}. See the section \"Thickness of the acceptance list\".\n",
            "这个结论有多大份量，取决于验收清单有多厚：{}{}。见“验收清单的厚度”一节。\n",
            s.thickness.brief(),
            match s.thickness.escaped() {
                0 => String::new(),
                escaped => tf!(
                    "; differences found only outside the acceptance list: {escaped}",
                    "；清单之外才发现的差异 {escaped} 条"
                ),
            }
        )
    );
    let accepted = s.evaluation.as_ref().map_or(0, |evaluation| evaluation.judged.accepted.len());
    if accepted > 0 {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "{accepted} checks did not pass and are not counted as failures because the researcher accepted the difference. They are listed in the section \"Five-layer validation\".\n",
                "有 {accepted} 项检查没有通过，因为研究者接受了这些差异，所以不算失败。见“五层验证”一节。\n"
            )
        );
    }
    let waiting = s.awaiting_ruling();
    if !waiting.is_empty() {
        let ids: Vec<&str> = waiting.iter().map(|finding| finding.id.as_str()).collect();
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "**Findings classed as \"acceptable difference\" or \"reference defect\" without a ruling from the researcher, counted as untriaged: {} ({}).** A ruling can only be recorded by the researcher personally, on the Decisions page of the app or by running `veriport decide <id> --decision acceptable|reference-defect|bug --by <name>` in a terminal; `decided_by` in the finding file does not count.\n",
                "**有 {} 条发现被归为“可接受的差异”或“参考实现的缺陷”，但没有研究者的裁决，按未分类计：{}。** 裁决只能由研究者本人在界面的“决定”页记录，或在终端运行 `veriport decide <编号> --decision acceptable|reference-defect|bug --by 姓名` ，记录文件里的 `decided_by` 不算。\n",
                waiting.len(),
                ids.join(t!(", ", "、"))
            )
        );
    }

    let _ = writeln!(out, "{}", t!("| Metric | Current | Required |\n|---|---|---|", "| 指标 | 当前 | 要求 |\n|---|---|---|"));
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "| Holdout concordance | {} | ≥ {} |",
            "| 留出数据一致率 | {} | ≥ {} |",
            s.concordance_text(),
            percent(s.acceptance.holdout_concordance)
        )
    );
    let _ = writeln!(
        out,
        "{}",
        tf!("| Open bugs | {} | ≤ {} |", "| 未解决的 bug | {} | ≤ {} |", s.open_bugs, s.acceptance.max_open_bugs)
    );
    let _ = writeln!(
        out,
        "{}",
        tf!("| Untriaged differences | {} | ≤ {} |", "| 未分类的差异 | {} | ≤ {} |", s.untriaged, s.acceptance.max_untriaged)
    );
    let _ = writeln!(out, "{}", tf!("| Option coverage | {} | — |", "| 参数覆盖 | {} | — |", s.coverage_text()));
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "| Cross-check | {} | {} |",
            "| 交叉检验 | {} | {} |",
            s.crosscheck_text(),
            if s.acceptance.require_crosscheck { t!("must have been run on the current code", "必须针对当前代码做过") } else { "—" }
        )
    );
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "| Thickness of the acceptance list | {} | {} |",
            "| 验收清单的厚度 | {} | {} |",
            s.thickness.brief(),
            if s.acceptance.thickness.is_empty() {
                t!("the contract sets no floor", "契约没有规定下限")
            } else {
                t!("see the section \"Thickness of the acceptance list\"", "见“验收清单的厚度”一节")
            }
        )
    );
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "| Issues in the reference software itself | {} | for the researcher to decide |",
            "| 参考软件自身的问题 | {} | 由研究者决定 |",
            s.reference_issues_text()
        )
    );
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "| Run time (relative to the reference software) | {} | ≤ {} |",
            "| 用时（相对参考软件） | {} | ≤ {} |",
            s.time_text(),
            ratio(s.acceptance.time_ratio)
        )
    );
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "| Peak memory (relative to the reference software) | {} | ≤ {} |\n",
            "| 峰值内存（相对参考软件） | {} | ≤ {} |\n",
            s.memory_text(),
            ratio(s.acceptance.memory_ratio)
        )
    );
    if let Some(seconds) = too_brief(&s.metrics) {
        let _ = writeln!(
            out,
            "{}\n",
            tf!(
                "The timed cases take the reference software {seconds:.2} s in total, so the run time above mostly compares how fast the programs start. It says little about the speed on real data.",
                "计时的用例里参考软件一共只跑了 {seconds:.2} 秒，所以上面的用时主要比的是启动快慢，说明不了处理真实数据的速度。"
            )
        );
    }
    match s.performance.text() {
        Some(text) => {
            let _ = writeln!(
                out,
                "{}",
                tf!(
                    "Conditions of the run time and memory comparison (from the contract): {text}. The actual measurement is made on the evaluator's machine.",
                    "用时和内存的比较条件（契约）：{text}。实际测量在评估方的机器上进行。"
                )
            );
        }
        None => {
            let _ = writeln!(
                out,
                "{}",
                t!(
                    "The contract does not state the conditions of the run time and memory comparison (target platform, number of threads, dataset).",
                    "契约没有写明用时和内存的比较条件（目标平台、线程数、数据集）。"
                )
            );
        }
    }
    if !s.performance.allowed_result_changes.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "Optimizations that change results and that the contract allows: {}.",
                "契约允许的、会改变结果的优化：{}。",
                s.performance.allowed_result_changes.join(t!("; ", "；"))
            )
        );
    }
    out.push('\n');

    if !s.blockers.is_empty() {
        let _ = writeln!(out, "{}", t!("## Reasons the contract is not met\n", "## 未达标的原因\n"));
        for blocker in &s.blockers {
            let _ = writeln!(out, "- {blocker}");
        }
        out.push('\n');
    }

    let _ = writeln!(out, "{}", t!("## Five-layer validation\n", "## 五层验证\n"));
    match &s.evaluation {
        None => {
            let _ = writeln!(out, "{}", t!("No evaluation results yet.\n", "还没有评估结果。\n"));
        }
        Some(evaluation) => {
            let outcome = &evaluation.outcome;
            let _ = writeln!(
                out,
                "{}",
                tf!(
                    "{}. Evaluated at {}; cases run: {}; evidence files sealed by the evaluator: {}. {}\n",
                    "{}。评估时间 {}，运行用例 {} 个，评估方封存的证据文件 {} 个。{}\n",
                    capitalized(&evaluation.kind()),
                    evaluation.evaluated_at,
                    outcome.cases_run,
                    evaluation.evidence_sealed,
                    if evaluation.stale {
                        t!(
                            "**This evaluation is out of date.**",
                            "**这次评估结果已过期。**"
                        )
                    } else {
                        ""
                    }
                )
            );
            let snap=&evaluation.snapshot;
            if !snap.build_inputs.is_empty(){
                let _=writeln!(out,"{}",tf!(
                    "Platform `{}` · {} cases in scope · policy v{} · {}\n\nBuild inputs `{}` · public evidence `{}` · holdout version `{}`\n",
                    "平台 `{}` · 范围内 {} 个用例 · 策略 v{} · {}\n\n构建输入 `{}` · 公开证据 `{}` · 留出版本 `{}`\n",
                    snap.platform,snap.checks.len(),snap.policy_version,
                    if !snap.isolation_tested{t!("no isolation proof","未证明隔离")}else if snap.dedicated_runner{
                        t!("dedicated runner verified","专用执行服务已验证")
                    }else{t!("sandbox verified","沙箱实测通过")},
                    snap.build_inputs,snap.public_evidence,snap.holdout_version
                ));
                if snap.restricted_service && outcome.build_ok && outcome.metrics.reference_seconds.is_none(){
                    let _=writeln!(out,"{}\n",t!("No complete paired performance measurement. Check the portable reference commands and their sealed outputs.",
                        "缺少完整的同机性能测量。请核对可重放的参考命令、程序版本和封存输出。"));
                }
            }
            let _ = writeln!(
                out,
                "{}",
                t!("| Layer | Passed / checks | Question answered |\n|---|---|---|", "| 层次 | 通过 / 检查项 | 回答的问题 |\n|---|---|---|")
            );
            for layer in Layer::REQUIRED {
                let (passed, total) = outcome.tally(layer);
                let _ = writeln!(out, "| {} | {passed} / {total} | {} |", layer.label(), layer_note(layer));
            }
            if outcome.holdout_skipped > 0 {
                let _ = writeln!(
                    out,
                    "{}",
                    tf!(
                        "\nHoldout cases not run: {}. The environment of this evaluation has no holdout data.",
                        "\n有 {} 个留出用例没有运行：这次评估的环境里没有留出数据。",
                        outcome.holdout_skipped
                    )
                );
            }
            out.push('\n');
            let accepted = &evaluation.judged.accepted;
            if !accepted.is_empty() {
                let _ = writeln!(
                    out,
                    "{}",
                    tf!(
                        "Differences the researcher accepted ({}). These checks did not pass; they do not count against the verdict as long as the difference does not grow beyond what it was when it was accepted:\n",
                        "研究者接受的差异（{} 项）。这些检查没有通过；只要差异不超过接受时的程度，就不影响结论：\n",
                        accepted.len()
                    )
                );
                let _ = writeln!(
                    out,
                    "{}",
                    t!(
                        "| Case | Check | Matched / total | Finding | Accepted by | Reason | Difference |\n|---|---|---|---|---|---|---|",
                        "| 用例 | 检查 | 一致 / 总数 | 发现 | 接受人 | 理由 | 差异 |\n|---|---|---|---|---|---|---|"
                    )
                );
                for item in accepted {
                    let (result, ruling) = (&item.result, &item.waiver.ruling);
                    let _ = writeln!(
                        out,
                        "| {} | {} | {} | {} | {} | {} | {} |",
                        cell(&result.case),
                        cell(&result.name),
                        if result.total == 0 { String::new() } else { format!("{} / {}", result.matched, result.total) },
                        item.waiver.finding,
                        cell(&tf!("{} ({}), as \"{}\"", "{}（{}），归为“{}”", ruling.by, ruling.at, item.waiver.class.label())),
                        cell(&ruling.note),
                        cell(&result.detail)
                    );
                }
                out.push('\n');
            }
            let failed = &evaluation.judged.failed;
            if !failed.is_empty() {
                let _ = writeln!(out, "{}", t!("Failed checks:\n", "未通过的检查：\n"));
                let _ = writeln!(
                    out,
                    "{}",
                    t!(
                        "| Case | Layer | Check | Matched / total | First diverging stage | Detail |\n|---|---|---|---|---|---|",
                        "| 用例 | 层次 | 检查 | 一致 / 总数 | 首个分歧阶段 | 说明 |\n|---|---|---|---|---|---|"
                    )
                );
                for result in failed {
                    let counts = if result.total == 0 {
                        String::new()
                    } else {
                        format!("{} / {}", result.matched, result.total)
                    };
                    let _ = writeln!(
                        out,
                        "| {} | {} | {} | {} | {} | {} |",
                        cell(&result.case),
                        result.layer.label(),
                        cell(&result.name),
                        cell(&counts),
                        cell(&result.stage),
                        cell(&result.detail)
                    );
                }
                out.push('\n');
            }
        }
    }

    render_thickness(&mut out, s);

    let _ = writeln!(
        out,
        "{}",
        tf!("## Milestones ({} / {})\n", "## 里程碑（{} / {}）\n", s.milestones_passed, s.milestones.len())
    );
    if s.milestones.is_empty() {
        let _ = writeln!(out, "{}", t!("None defined yet.\n", "尚未定义。\n"));
    } else {
        let _ = writeln!(
            out,
            "{}",
            t!(
                "| ID | Content | Source of the reference result | Status |\n|---|---|---|---|",
                "| 编号 | 内容 | 参考结果来源 | 状态 |\n|---|---|---|---|"
            )
        );
        for row in &s.milestones {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} |",
                cell(&row.milestone.id),
                cell(&row.milestone.title),
                cell(&row.milestone.oracle),
                row.label()
            );
        }
        out.push('\n');
    }

    for class in Class::ALL {
        let items = s.in_class(class);
        let _ = writeln!(out, "{}", tf!("## {} ({})\n", "## {}（{}）\n", capitalized(class.label()), items.len()));
        let _ = writeln!(out, "{}\n", class_note(class));
        if class == Class::Uncovered && !s.excluded.is_empty() {
            let _ = writeln!(
                out,
                "{}",
                tf!(
                    "Features the contract explicitly excludes: {}.\n",
                    "契约明确排除的功能：{}。\n",
                    s.excluded.join(t!(", ", "、"))
                )
            );
        }
        if items.is_empty() {
            let _ = writeln!(out, "{}", t!("None.\n", "无。\n"));
            continue;
        }
        let _ = writeln!(
            out,
            "{}",
            t!(
                "| ID | Title | Severity | Stage | Records affected | Changes downstream results | Status | Basis |\n|---|---|---|---|---|---|---|---|",
                "| 编号 | 标题 | 严重程度 | 阶段 | 影响记录 | 改变下游结果 | 状态 | 依据 |\n|---|---|---|---|---|---|---|---|"
            )
        );
        for finding in items {
            let basis = if finding.problems.is_empty() {
                // 裁决人只显示工具核对过的：研究者用 veriport decide 记下的，或者 auto。
                let by = match (&finding.ruling, finding.decided_by.as_str()) {
                    (Some(ruling), by) if !by.is_empty() => {
                        tf!("ruled by researcher {} ({})", "研究者 {} 裁决（{}）", ruling.by, ruling.at)
                    }
                    (_, "auto") => {
                        t!("the reference software itself is not deterministic (auto)", "参考软件自身不确定（auto）").to_string()
                    }
                    _ => String::new(),
                };
                match (by.as_str(), finding.evidence.as_str()) {
                    ("", "") => String::new(),
                    ("", evidence) => evidence.to_string(),
                    (by, "") => by.to_string(),
                    (by, evidence) => tf!("{by}: {evidence}", "{by}：{evidence}"),
                }
            } else {
                tf!("record not compliant: {}", "记录不合规：{}", finding.problems.join(t!("; ", "；")))
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                cell(&finding.id),
                cell(&finding.title),
                cell(&finding.severity),
                cell(&finding.stage),
                finding.impact(),
                cell(&finding.downstream),
                finding.status.label(),
                cell(&basis)
            );
        }
        out.push('\n');
    }

    render_reference_issues(&mut out, s);
    render_performance(&mut out, s);
    render_advice(&mut out, s);

    let _ = writeln!(out, "{}", t!("## Integrity of the acceptance criteria\n", "## 验收标准的完整性\n"));
    match &s.check.approved {
        Some((by, at)) => {
            let _ = writeln!(out, "{}", tf!("- The contract was approved by {by} at {at}.", "- 契约由 {by} 于 {at} 批准。"));
        }
        None => {
            let _ = writeln!(out, "{}", t!("- The contract is not approved yet.", "- 契约尚未批准。"));
        }
    }
    let _ = writeln!(out, "{}", tf!("- Sealed acceptance files: {}.", "- 已封存的验收文件：{} 个。", s.check.sealed));
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "- Modified: {}; deleted: {}; not sealed yet: {}.",
            "- 被修改：{} 个；被删除：{} 个；尚未封存：{} 个。",
            s.check.modified.len(),
            s.check.missing.len(),
            s.check.unsealed.len()
        )
    );
    let _ = writeln!(
        out,
        "{}",
        tf!("- Fixed bugs: {}; iterations: {}.", "- 已修复的 bug：{} 个；迭代轮数：{}。", s.fixed_bugs, s.iteration)
    );
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "\nGenerated at {}. This file is produced by `veriport report`; do not edit it by hand.",
            "\n生成时间：{}。本文件由 `veriport report` 生成，不要手工编辑。",
            chrono::Local::now().format("%Y-%m-%d %H:%M")
        )
    );
    out
}

/// 验收清单的厚度：通过的是一份多厚的清单。
fn render_thickness(out: &mut String, s: &Summary) {
    let _ = writeln!(out, "{}", t!("## Thickness of the acceptance list\n", "## 验收清单的厚度\n"));
    let _ = writeln!(
        out,
        "{}",
        t!(
            "\"Meets the contract\" only says that the implementation passed every item on the list; when the list is thin, the statement carries little weight. The numbers below are counted by the tool from the sealed list, the accepted evaluation and the cross-check record; agents cannot fill them in. Quantity is not quality (a list can be made thicker with repetitive cases), so the last row matters most: how many differences the five-layer validation failed to catch and were found only by the cross-check or by some other route.\n",
            "“满足契约”只说明实现通过了清单里的每一项，清单薄，这句话就轻。下面的数字由工具从已封存的清单、采信的评估和交叉检验记录里数出来，Agent 不能填写。数量不等于质量（清单可以靠重复的用例变厚），所以最后一行最要紧：五层验证没拦住、靠交叉检验或别的途径才发现的差异有多少条。\n"
        )
    );
    let floors = &s.acceptance.thickness;
    let _ = writeln!(
        out,
        "{}",
        t!("| Metric | Current | Contract floor |\n|---|---|---|", "| 指标 | 当前 | 契约下限 |\n|---|---|---|")
    );
    for (name, value, floor) in s.thickness.rows(floors) {
        let _ = writeln!(out, "| {name} | {value} | {floor} |");
    }
    out.push('\n');
    if floors.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            t!(
                "The contract sets no floor (`acceptance.thickness`), so this section does not affect the verdict and serves for comparison only: to see how much thicker or thinner the list of another port of the same reference software is, put the two side by side with `veriport thickness --against <another project>`.\n",
                "契约没有规定下限（`acceptance.thickness`），所以这一节不影响结论，只供比较：同一个参考软件的另一次移植，清单厚多少、薄多少，用 `veriport thickness --against <另一个项目>` 并排看。\n"
            )
        );
    }
    if s.thickness.shared_probes == 0 {
        let _ = writeln!(
            out,
            "{}",
            t!(
                "The probe library was not used: none of the inputs that other ports have accumulated for the same reference software (`veriport corpus status`) was imported.\n",
                "没有用到探测库：别的移植在同一个参考软件上积累的输入（`veriport corpus status`）一份也没有导入。\n"
            )
        );
    }
}

fn megabytes(bytes: u64) -> String {
    if bytes == 0 {
        "—".to_string()
    } else {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    }
}

fn seconds(value: f64) -> String {
    if value >= 10.0 {
        tf!("{value:.1} s", "{value:.1} 秒")
    } else {
        tf!("{value:.3} s", "{value:.3} 秒")
    }
}

fn series_row(out: &mut String, bench: &str, series: &bench::Series, against: Option<f64>) {
    if !series.ok() {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "| {} | {} | did not finish: {} | — | — | — | — | — |",
                "| {} | {} | 没有跑完：{} | — | — | — | — | — |",
                cell(bench),
                cell(&series.name),
                cell(&series.failed)
            )
        );
        return;
    }
    let counters = &series.counters;
    let percent = |rate: Option<f64>| rate.map_or("—".to_string(), |rate| format!("{:.1}%", rate * 100.0));
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "| {} | {} | {} (median {}, {} runs) | {} | {} | {} | {} | {} |",
            "| {} | {} | {}（中位 {}，{} 次） | {} | {} | {} | {} | {} |",
            cell(bench),
            cell(&series.name),
            seconds(series.seconds_min),
            seconds(series.seconds_median),
            series.runs,
            against.map_or("—".to_string(), |base| ratio(series.seconds_min / base)),
            megabytes(series.peak_rss_bytes),
            counters.ipc().map_or("—".to_string(), |ipc| format!("{ipc:.2}")),
            percent(counters.cache_miss_rate()),
            percent(counters.branch_miss_rate()),
        )
    );
}

/// 性能证据：基准、阶段用时、与上一版代码的变化。
fn render_performance(out: &mut String, s: &Summary) {
    let _ = writeln!(out, "{}", t!("## Performance evidence\n", "## 性能证据\n"));
    let _ = writeln!(
        out,
        "{}",
        t!(
            "This section shows where the time goes, what it is compared with and whether it changed after a modification. It comes from `veriport bench`: measured on this machine, not signed, and without effect on the verdict above. The run time and memory ratios that count toward the verdict are measured by the evaluator.\n",
            "这一节说明时间花在哪、与谁比、改动之后有没有变化，来自 `veriport bench`。它是本机测量，不签名，不影响上面的结论；计入结论的用时和内存倍数由评估器测量。\n"
        )
    );
    let Some(evidence) = &s.bench else {
        let _ = writeln!(out, "{}", t!("No benchmark record yet.\n", "还没有基准记录。\n"));
        return;
    };
    let _ = writeln!(out, "{}", tf!("Measured on: {}.", "测量机器：{}。", evidence.machine.label()));
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "Hardware counters: {}.\n",
            "硬件计数器：{}。\n",
            if evidence.machine.counters.is_empty() {
                t!("not available on this machine", "这台机器上拿不到")
            } else {
                evidence.machine.counters.as_str()
            }
        )
    );
    let _ = writeln!(
        out,
        "{}",
        t!(
            "| Benchmark | Who | Shortest time | Relative to the reference software | Peak memory | IPC | Cache miss rate | Branch misprediction rate |\n|---|---|---|---|---|---|---|---|",
            "| 基准 | 谁 | 最短用时 | 相对参考软件 | 峰值内存 | IPC | 缓存未命中率 | 分支预测失败率 |\n|---|---|---|---|---|---|---|---|"
        )
    );
    for (bench, stale) in &evidence.benches {
        let mut name = bench.id.clone();
        if !bench.kernel.is_empty() {
            name.push_str(&tf!(" (kernel {})", "（内核 {}）", bench.kernel));
        }
        if bench.threads != 1 {
            name.push_str(&tf!(", {} threads", "，{} 线程", bench.threads));
        }
        match bench.verified {
            Some(true) => name.push_str(t!(", output verified", "，输出已校验")),
            Some(false) => name.push_str(t!(", **output verification failed**", "，**输出校验未通过**")),
            None => name.push_str(t!(", output not verified", "，输出未校验")),
        }
        if *stale {
            name.push_str(t!(", **result for old code**", "，**旧代码的结果**"));
        }
        let reference = bench.reference().map(|series| series.seconds_min);
        series_row(out, &name, &bench.candidate, reference);
        for baseline in &bench.baselines {
            series_row(out, "", baseline, if baseline.reference { None } else { reference });
        }
    }
    out.push('\n');

    let staged: Vec<_> = evidence.benches.iter().filter(|(bench, _)| !bench.candidate.stages.is_empty()).collect();
    if !staged.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            t!(
                "Time per stage (the implementation; summed over threads when multithreaded):\n",
                "各阶段用时（实现；多线程时各线程相加）：\n"
            )
        );
        let _ = writeln!(
            out,
            "{}",
            t!(
                "| Benchmark | Stage | Time | Share of all stages | Same stage in the reference software |\n|---|---|---|---|---|",
                "| 基准 | 阶段 | 用时 | 占各阶段之和 | 参考软件同一阶段 |\n|---|---|---|---|---|"
            )
        );
        for (bench, _) in staged {
            let total: f64 = bench.candidate.stages.iter().map(|stage| stage.seconds).sum();
            for stage in &bench.candidate.stages {
                let theirs = bench
                    .reference()
                    .and_then(|series| series.stages.iter().find(|other| other.name == stage.name))
                    .map_or("—".to_string(), |other| seconds(other.seconds));
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {:.0}% | {} |",
                    cell(&bench.id),
                    cell(&stage.name),
                    seconds(stage.seconds),
                    if total > 0.0 { stage.seconds / total * 100.0 } else { 0.0 },
                    theirs
                );
            }
        }
        out.push('\n');
    }

    if !evidence.changes.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            t!("Compared with the previous version of the code (same machine):\n", "与上一版代码相比（同一台机器）：\n")
        );
        let _ = writeln!(
            out,
            "{}",
            t!(
                "| Benchmark | Before | Now | Time relative to before | IPC |\n|---|---|---|---|---|",
                "| 基准 | 之前 | 现在 | 用时变为 | IPC |\n|---|---|---|---|---|"
            )
        );
        for change in &evidence.changes {
            let ipc = match (change.ipc_before, change.ipc_after) {
                (Some(before), Some(after)) => format!("{before:.2} → {after:.2}"),
                _ => "—".to_string(),
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                cell(&change.id),
                seconds(change.before),
                seconds(change.after),
                ratio(change.factor()),
                ipc
            );
        }
        out.push('\n');
    }
}

/// 参考软件自身的问题：现象、证据、影响，以及研究者的决定。
fn render_reference_issues(out: &mut String, s: &Summary) {
    let _ = writeln!(
        out,
        "{}",
        tf!("## Issues in the reference software itself ({})\n", "## 参考软件自身的问题（{}）\n", s.reference_issues.len())
    );
    let _ = writeln!(
        out,
        "{}",
        t!(
            "The goal of this port is byte-for-byte agreement with the reference software. Suspected bugs, hard-coded assumptions and behavior that contradicts its own documentation were therefore carried over exactly as they are. They are not errors of the port and do not affect the verdict above; but \"agrees with the reference software\" is not the same as \"the result is correct\". Whether each item below is kept as it is or corrected can only be decided by the researcher; an agent cannot decide on the researcher's behalf.\n",
            "这次移植的目标是与参考软件逐字节一致。参考软件里疑似的 bug、写死的假设、与自己文档不符的行为，也因此被原样搬了过来。它们不是移植的错误，不影响上面的结论；但“与参考软件一致”不等于“结果正确”。下面每一条是保持一致还是改正，只能由研究者决定，Agent 不能替研究者做。\n"
        )
    );
    if s.reference_issues.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "None recorded yet. This does not mean the reference software has no issues, only that nobody has written them down (`veriport issue new`). {}\n",
                "还没有记录。这不说明参考软件没有问题，只说明没有人把它们记下来（`veriport issue new`）。{}\n",
                if s.pending_decisions > 0 {
                    tf!(
                        "Items pending decision in `decisions/queue.md`: {}; some of them may belong here.",
                        "`decisions/queue.md` 里有 {} 条待裁决事项，其中可能有属于这一类的。",
                        s.pending_decisions
                    )
                } else {
                    String::new()
                }
            )
        );
        return;
    }
    let pending = s.reference_issues_pending();
    if pending > 0 {
        let _ = writeln!(
            out,
            "{}",
            tf!("**Awaiting the researcher's decision: {pending}.**\n", "**有 {pending} 条等研究者决定。**\n")
        );
    }
    // 按记录里的 `affects_results` 排，不按显示用的标签：标签随输出语言变。0 影响，1 不清楚，2 不影响。
    let rank = |issue: &Issue| match issue.affects_results.as_str() {
        "yes" | "true" => 0,
        "no" | "false" => 2,
        _ => 1,
    };
    let mut ordered: Vec<&Issue> = s.reference_issues.iter().collect();
    ordered.sort_by_key(|issue| (rank(issue), issue.id.clone()));
    let count = |wanted: i32| ordered.iter().filter(|issue| rank(issue) == wanted).count();
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "Ordered by whether they affect scientific results: {} affecting, {} unclear, {} not affecting. The \"Related\" column gives the ID of the same matter in `decisions/queue.md`; the two places describe the same thing, so do not count it twice.\n",
            "按是否影响科学结果排列：影响 {} 条，不清楚 {} 条，不影响 {} 条。“相关”一栏是 `decisions/queue.md` 里同一件事的编号，两处说的是同一件事，不要重复计数。\n",
            count(0),
            count(1),
            count(2)
        )
    );
    let _ = writeln!(
        out,
        "{}",
        t!(
            "| ID | Affects scientific results | Kind | Symptom | Evidence | Effect on results | How the port handles it now | Related | Decision |\n|---|---|---|---|---|---|---|---|---|",
            "| 编号 | 影响科学结果 | 类型 | 现象 | 证据 | 影响 | 移植现在的处理 | 相关 | 决定 |\n|---|---|---|---|---|---|---|---|---|"
        )
    );
    for issue in ordered {
        let decision = if issue.pending() || issue.decided_by.is_empty() {
            issue.decision_label().to_string()
        } else {
            tf!("{} ({})", "{}（{}）", issue.decision_label(), issue.decided_by)
        };
        let evidence = if issue.problems.is_empty() {
            issue.evidence.clone()
        } else {
            tf!(
                "{} (record not compliant: {})",
                "{}（记录不合规：{}）",
                issue.evidence,
                issue.problems.join(t!("; ", "；"))
            )
        };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            cell(&issue.id),
            issue.affects_label(),
            cell(issue.kind_label()),
            cell(&issue.title),
            cell(&evidence),
            cell(&issue.impact),
            issue.handling_label(),
            if issue.related.is_empty() { "—".to_string() } else { cell(&issue.related) },
            decision
        );
    }
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "\nThe details of each item are in the file of the same name under `{}/`.\n",
            "\n每条的详细说明在 `{}/` 下的同名文件里。\n",
            refissue::ISSUES_DIR
        )
    );
}

fn advice_table(out: &mut String, items: &[&Advice]) {
    let _ = writeln!(
        out,
        "{}",
        t!(
            "| ID | Category | Advice | Expected gain | Cost | Basis | Status |\n|---|---|---|---|---|---|---|",
            "| 编号 | 类别 | 建议 | 预期收益 | 代价 | 依据 | 状态 |\n|---|---|---|---|---|---|---|"
        )
    );
    for advice in items {
        let status = if advice.decided_by.is_empty() {
            advice.status_label().to_string()
        } else {
            tf!("{} ({})", "{}（{}）", advice.status_label(), advice.decided_by)
        };
        let basis = if advice.problems.is_empty() {
            advice.basis.clone()
        } else {
            tf!(
                "{} (record not compliant: {})",
                "{}（记录不合规：{}）",
                advice.basis,
                advice.problems.join(t!("; ", "；"))
            )
        };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {} |",
            cell(&advice.id),
            cell(advice.kind_label()),
            cell(&advice.title),
            cell(&advice.gain),
            cell(&advice.cost),
            cell(&basis),
            status
        );
    }
    out.push('\n');
}

/// 复现之后的建议：工具根据证据给的提示，加上各角色写下的建议。
fn render_advice(out: &mut String, s: &Summary) {
    let _ = writeln!(out, "{}", t!("## Advice after reproduction\n", "## 复现之后的建议\n"));
    let _ = writeln!(
        out,
        "{}",
        t!(
            "The sections above answer \"does it agree with the reference software\". This section answers \"once it agrees, what is worth doing next\". It does not affect the verdict. Advice falls into two kinds: advice that leaves the default output unchanged involves no scientific trade-off, though it may require widening the scope of the contract (new options); advice that changes the output means no longer agreeing with the reference software, and can only be decided by the researcher.\n",
            "上面各节回答“与参考软件是否一致”。这一节回答“一致之后，下一步值得做什么”。它不影响结论。建议分两类：不改变默认输出的不涉及科学上的取舍，但可能要扩大契约的范围（新增参数）；会改变输出的意味着不再与参考软件一致，只能由研究者决定。\n"
        )
    );
    if !s.hints.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            t!("Hints the tool derived from the performance evidence:\n", "工具根据性能证据给出的提示：\n")
        );
        for hint in &s.hints {
            let _ = writeln!(out, "- {hint}");
        }
        out.push('\n');
    }
    let open: Vec<&Advice> = s.advice.iter().filter(|advice| advice.open()).collect();
    let safe: Vec<&Advice> = open.iter().copied().filter(|advice| advice.effect == Effect::Preserves).collect();
    let changing: Vec<&Advice> = open.iter().copied().filter(|advice| advice.effect != Effect::Preserves).collect();
    let _ = writeln!(out, "{}", tf!("### Does not change results ({})\n", "### 不改变结果（{}）\n", safe.len()));
    if safe.is_empty() {
        let _ = writeln!(out, "{}", t!("None.\n", "无。\n"));
    } else {
        advice_table(out, &safe);
    }
    let _ = writeln!(
        out,
        "{}",
        tf!(
            "### Changes results, needs the researcher's decision ({})\n",
            "### 会改变结果，需要研究者决定（{}）\n",
            changing.len()
        )
    );
    if changing.is_empty() {
        let _ = writeln!(out, "{}", t!("None.\n", "无。\n"));
    } else {
        advice_table(out, &changing);
    }
    let closed: Vec<&Advice> = s.advice.iter().filter(|advice| !advice.open()).collect();
    if !closed.is_empty() {
        let _ = writeln!(out, "{}", tf!("### Done or declined ({})\n", "### 已完成或不采纳（{}）\n", closed.len()));
        advice_table(out, &closed);
    }
    if s.pending_decisions > 0 {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "Items in `decisions/queue.md` still pending decision by the researcher: {}. Those that overlap with the issues above are marked in the \"Related\" column. A decision is recorded by the researcher personally, on the Decisions page of the app or by running `veriport decide Q<number> --decision <chosen option> --by <name>`; what is written in the file does not count.\n",
                "`decisions/queue.md` 里还有 {} 条待裁决事项没有研究者的决定，其中与上面的问题重叠的已在“相关”一栏标出。决定由研究者本人在界面的“决定”页记录，或运行 `veriport decide Q<编号> --decision <选的选项> --by 姓名`；写在文件里的不算。\n",
                s.pending_decisions
            )
        );
    }
    if !s.decided_questions.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            tf!(
                "### Pending-decision items the researcher has decided ({})\n",
                "### 研究者已决定的待裁决事项（{}）\n",
                s.decided_questions.len()
            )
        );
        let _ = writeln!(
            out,
            "{}",
            t!("| ID | Decision | Decided by | Time | Note |\n|---|---|---|---|---|", "| 编号 | 决定 | 决定人 | 时间 | 说明 |\n|---|---|---|---|---|")
        );
        for ruling in &s.decided_questions {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                cell(&ruling.id),
                cell(&ruling.decision),
                cell(&ruling.by),
                cell(&ruling.at),
                cell(&ruling.note)
            );
        }
        out.push('\n');
    }
}

/// 生成报告并写入 `validation/REPORT.md`。
///
/// The file is written in the project's report language; the returned summary is in the caller's
/// language, for printing on the terminal.
pub fn write(project: &Project) -> Result<Summary> {
    write_in(project, project.report_lang())
}

/// Like [`write`], with the report language given explicitly.
pub fn write_in(project: &Project, lang: crate::lang::Lang) -> Result<Summary> {
    let text = crate::lang::with(lang, || summarize(project).map(|summary| render(&summary)))?;
    let path = project.path(REPORT);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&path, text).with_context(|| tf!("cannot write {REPORT}", "无法写入 {REPORT}"))?;
    summarize(project)
}

/// 文字里的提交编号只留前 8 位，两边的括号和标点不动。
fn shorten_commits(text: &str) -> String {
    text.split_inclusive(|c: char| !c.is_ascii_alphanumeric())
        .map(|part| {
            let word = part.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
            if word.len() >= 20 && word.bytes().all(|byte| byte.is_ascii_hexdigit()) { format!("{}{}", &word[..8], &part[word.len()..]) } else { part.to_string() }
        })
        .collect()
}

#[cfg(test)]
mod title_tests {
    #[test]
    fn commits_in_titles_are_shortened() {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        for (long, short) in [
            (format!("tool {commit}"), "tool 01234567"),
            (format!("tool 1.5-r133 (v1.5, {commit})"), "tool 1.5-r133 (v1.5, 01234567)"),
            (format!("工具（{commit}）"), "工具（01234567）"),
            ("fastx_trimmer 0.0.14".into(), "fastx_trimmer 0.0.14"),
        ] {
            assert_eq!(super::shorten_commits(&long), short);
        }
    }
}
