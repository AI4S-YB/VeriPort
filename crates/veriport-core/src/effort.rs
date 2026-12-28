//! 及时脱困：一处一直改却没有进展时，由程序喊停，不靠监督者自己数。
//!
//! 管三件事，都在监督者把工作交给角色 Agent 的那一刻（`veriport guard`）判断：
//!
//! - **实现没有进展**。一次“实现 Agent 的调用”算一轮。两次调用之间，有检查第一次通过、没通过的检查比以往都少、
//!   某项检查的差异至少减半，或者关掉了以前没关过的发现，就算有进展。只看“这次比上次好”不行：
//!   修好 A、弄坏 B，再修好 B、弄坏 A，每次都像有进展。这里的每一种进展都只能发生有限次，所以不会一直转下去。
//!   连续没有进展到了 [`PATIENCE`] 的次数就逐级换路：先查原因、换做法，再拆小，最后标成受阻、交给研究者。
//! - **性能**。达到契约的要求之后，或者连续 [`PERF_PATIENCE`] 次调用没有变快，性能 Agent 不能再改实现；
//!   诊断、基准和建议照常写。
//! - **契约的预算**：`budget.max_iterations` 用完之后不再开始新的实现工作。一次合并（成功或不成功）算一轮。
//!
//! 另外每个角色的一次调用有时间上限（[`overdue`]）：到点之后工具调用都被拒绝，只能交代做到哪里然后返回。
//!
//! 这里只决定什么时候换路，不改变验收：受阻的里程碑在报告里仍然是没有通过。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::eval::{CheckResult, EvalOutcome};
use crate::findings::{self, Class};
use crate::project::Project;
use crate::{accepted, branches, events, lang, rulings, shadow};

pub const FILE: &str = "veriport/effort.json";
/// 连续几次没有进展时：查原因换做法、拆小、标成受阻。
pub const PATIENCE: [u32; 3] = [3, 4, 5];
/// 性能 Agent 连续几次调用没有变快就停。
pub const PERF_PATIENCE: u32 = 2;
/// 快了不到这么多不算变快：基准的波动就有这么大。
const FASTER: f64 = 0.95;

/// 一次角色调用的时间上限，分钟；0 表示不限。由启动器按用户的设置传给这次运行。
pub const ROLE_MINUTES_ENV: &str = "VERIPORT_ROLE_MINUTES";
pub const ROLE_MINUTES: u32 = 45;

/// 一个里程碑上花的工夫。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effort {
    /// 交给实现 Agent 几次。
    pub rounds: u32,
    /// 连续几次没有进展。
    pub idle: u32,
    /// 上一次交出去之后有没有进展。
    advanced: bool,
    /// 上一次没有放行：再来时不重复计数。
    refused: bool,
    /// 已经提醒到第几级。
    warned: usize,
    /// 分支最近一次评估里没有通过的检查。
    pub failing: Vec<String>,
    /// 分支最近一次评估全部通过，之后也没有冲突。
    clean: bool,
    /// 分支的历次评估里，没通过的检查最少有几项。
    fewest: Option<usize>,
    /// 曾经通过的检查。
    passed: BTreeSet<String>,
    /// 还没通过的检查：差异最少时有几条。
    left: BTreeMap<String, u64>,
    /// 曾经关掉的发现（按来源记，同一个来源再次关掉不算进展）。
    closed: BTreeSet<String>,
    /// 停下来等研究者的那个事项的编号；对照副本里不问研究者，写 `-`。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub halted: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Perf {
    calls: u32,
    idle: u32,
    faster: bool,
    /// 最近一次计时：用时和内存相对契约上限的倍数里较大的一个。
    over: Option<f64>,
    best: Option<f64>,
    /// 以前通过、现在不通过的检查：性能 Agent 要能修好它自己弄坏的。
    broken: bool,
    passed: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Ledger {
    milestones: BTreeMap<String, Effort>,
    perf: Perf,
}

fn load(project: &Project) -> Result<Ledger> {
    match fs::read_to_string(project.path(FILE)) {
        Ok(text) => serde_json::from_str(&text).with_context(|| tf!("{FILE} is malformed", "{FILE} 格式错误")),
        Err(_) => Ok(Ledger::default()),
    }
}

fn edit<T>(project: &Project, change: impl FnOnce(&mut Ledger) -> Result<T>) -> Result<T> {
    let _alone = project.exclusive("effort")?;
    let mut ledger = load(project)?;
    let before = ledger.clone();
    let done = change(&mut ledger)?;
    if ledger != before {
        fs::write(project.path(FILE), serde_json::to_string_pretty(&ledger)? + "\n").with_context(|| tf!("cannot write {FILE}", "无法写入 {FILE}"))?;
    }
    Ok(done)
}

/// 每个里程碑现在的情况，给 `veriport branch` 显示。
pub fn all(project: &Project) -> BTreeMap<String, Effort> {
    load(project).map(|ledger| ledger.milestones).unwrap_or_default()
}

/// 研究者退回了版本：以前的计数不再说明问题。
pub(crate) fn forget(project: &Project) -> Result<()> {
    edit(project, |ledger| {
        *ledger = Ledger::default();
        Ok(())
    })
}

/// 去掉已经归类、确认不是实现的错的，以及研究者接受的，剩下真正没通过的检查。
pub(crate) fn unsettled<'a>(project: &Project, failed: &[&'a CheckResult]) -> Result<Vec<&'a CheckResult>> {
    if failed.is_empty() {
        return Ok(Vec::new());
    }
    let settled: BTreeSet<String> = findings::load_all(project)?.into_iter().filter(|finding| !matches!(finding.class, Class::Bug | Class::Untriaged)).map(|finding| finding.source).collect();
    let waivers = accepted::load(project)?;
    Ok(failed
        .iter()
        .filter(|result| waivers.covers(result).is_none() && (waivers.exceeded(result) || !settled.contains(&format!("eval:{}", result.key()))))
        .copied()
        .collect())
}

// ───────────────────────── 看到了什么 ─────────────────────────

impl Effort {
    /// 记下一项检查的结果；有进展时返回 true。
    fn learn(&mut self, result: &CheckResult) -> bool {
        let key = result.key();
        if result.passed {
            self.left.remove(&key);
            return self.passed.insert(key);
        }
        let left = result.total.saturating_sub(result.matched);
        match self.left.get(&key) {
            _ if left == 0 => false,
            Some(best) if left > best / 2 => false,
            known => {
                let halved = known.is_some();
                self.left.insert(key, left);
                halved
            }
        }
    }
}

/// 看一次评估的结果。项目本身的、里程碑分支里的都从这里过。
pub fn observe(project: &Project, outcome: &EvalOutcome) -> Result<()> {
    let home = branches::home(project);
    let failing = unsettled(&home, &outcome.failed())?;
    if let Some(mark) = branches::mark(&project.root) {
        return edit(&home, |ledger| {
            let effort = ledger.milestones.entry(mark.milestone).or_default();
            effort.clean = outcome.build_ok && failing.is_empty();
            effort.failing = failing.iter().map(|result| result.key()).collect();
            if !outcome.build_ok {
                return Ok(());
            }
            for result in &outcome.results {
                effort.advanced |= effort.learn(result);
            }
            effort.advanced |= effort.fewest.is_some_and(|fewest| failing.len() < fewest);
            effort.fewest = Some(effort.fewest.map_or(failing.len(), |fewest| fewest.min(failing.len())));
            Ok(())
        });
    }
    let limits = project.contract()?.acceptance;
    edit(&home, |ledger| {
        if !outcome.build_ok {
            ledger.perf.broken = true;
            return Ok(());
        }
        for result in &outcome.results {
            if let Some(effort) = ledger.milestones.get_mut(&result.milestone) {
                effort.advanced |= effort.learn(result);
            }
        }
        let perf = &mut ledger.perf;
        perf.broken = failing.iter().any(|result| perf.passed.contains(&result.key()));
        perf.passed.extend(outcome.results.iter().filter(|result| result.passed).map(CheckResult::key));
        let metrics = &outcome.metrics;
        // 参考软件跑得太短时，用时的倍数说明不了快慢，和报告一样不作判定。
        let judged = metrics.reference_seconds.is_none_or(|seconds| seconds >= crate::eval::SHORT_SECONDS);
        if let Some(time) = metrics.time_ratio.filter(|_| judged && limits.time_ratio > 0.0) {
            let memory = metrics.memory_ratio.filter(|_| limits.memory_ratio > 0.0).map_or(0.0, |memory| memory / limits.memory_ratio);
            let over = (time / limits.time_ratio).max(memory);
            perf.over = Some(over);
            if perf.best.is_none_or(|best| over < best * FASTER) {
                perf.faster |= perf.best.is_some();
                perf.best = Some(over);
            }
        }
        Ok(())
    })
}

/// 一轮审查记下了：审查有自己的轮数上限，照意见去修不算没有进展。
pub(crate) fn reviewed(project: &Project, id: &str) -> Result<()> {
    edit(project, |ledger| {
        ledger.milestones.entry(id.to_string()).or_default().advanced = true;
        Ok(())
    })
}

/// 合并时和主项目冲突：分支里现在有冲突标记，要先解决。
pub(crate) fn conflicted(project: &Project, id: &str) -> Result<()> {
    edit(project, |ledger| {
        ledger.milestones.entry(id.to_string()).or_default().clean = false;
        Ok(())
    })
}

/// 合并成功。第一次合并算进展；以后再合并的是修补，有没有用要看检查。
pub(crate) fn merged(project: &Project, id: &str, first: bool) -> Result<()> {
    edit(project, |ledger| {
        let effort = ledger.milestones.entry(id.to_string()).or_default();
        effort.failing.clear();
        effort.clean = true;
        if first {
            effort.advanced = true;
            ledger.perf.idle = 0;
        }
        Ok(())
    })
}

// ───────────────────────── 放不放行 ─────────────────────────

/// 这次委派做的是哪个里程碑。在分支目录里最清楚；否则看说明里点了谁的名，或者只有一个开着的分支。
fn milestone_of(project: &Project, description: &str) -> Option<String> {
    if let Some(mark) = branches::mark(&project.root) {
        return Some(mark.milestone);
    }
    let open: Vec<(String, String)> = branches::load(project)
        .ok()?
        .into_iter()
        .filter(|(_, branch)| branch.is_open())
        .map(|(id, branch)| (id, Path::new(&branch.dir).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()))
        .collect();
    let words: Vec<&str> = description.split(|c: char| !(c.is_alphanumeric() || "-_.".contains(c))).map(|word| word.trim_matches('.')).collect();
    let named = |wanted: &dyn Fn(&(String, String)) -> bool| open.iter().find(|one| wanted(one)).map(|(id, _)| id.clone());
    named(&|(_, dir)| words.contains(&dir.as_str())).or_else(|| named(&|(id, _)| words.contains(&id.as_str()))).or_else(|| match open.as_slice() {
        [(only, _)] => Some(only.clone()),
        _ => None,
    })
}

/// 监督者要把工作交给一个角色。不放行时返回理由，理由里写着接下来该怎么做。
pub fn on_delegate(project: &Project, role: &str, description: &str) -> Result<Option<String>> {
    let home = branches::home(project);
    if !matches!(role, "implementer" | "perf") {
        return Ok(None);
    }
    if let Some(reason) = over_budget(&home)? {
        return Ok(Some(reason));
    }
    if role == "perf" {
        edit(&home, |ledger| {
            let perf = &mut ledger.perf;
            // 没有可用的计时就无从判断快没快，不计数。
            let unmet = perf.over.is_some_and(|over| over > 1.0);
            perf.idle = if perf.calls > 0 && unmet && !perf.faster { perf.idle + 1 } else if perf.faster { 0 } else { perf.idle };
            perf.faster = false;
            perf.calls += 1;
            Ok(())
        })?;
        return Ok(None);
    }
    match milestone_of(project, description) {
        Some(id) => enter(&home, &id),
        None => Ok(None),
    }
}

/// 契约里的轮数用完了没有。
pub fn over_budget(project: &Project) -> Result<Option<String>> {
    let limit = project.contract()?.budget.max_iterations;
    let used = project.state()?.iteration;
    Ok((limit > 0 && used >= limit).then(|| {
        tf!(
            "the contract's budget of {limit} iterations is used up ({used}; every merge attempt counts as one). No further implementation work is started: finish the records, run veriport report, tell the researcher what is left and stop. Only the researcher can raise the limit (budget.max_iterations in the contract, then veriport relock)",
            "契约规定的 {limit} 轮已经用完（现在是 {used}，每次合并算一轮）。不再开始新的实现工作：整理好记录，运行 veriport report，告诉研究者还剩什么，然后停下。只有研究者能提高上限（契约里的 budget.max_iterations，改完运行 veriport relock）"
        )
    }))
}

/// 与这个里程碑有关、还没解决的发现，以及已经关掉的（来源）。没写里程碑的也算上。
fn records(project: &Project, id: &str) -> Result<(Vec<String>, BTreeSet<String>)> {
    // 对照副本没有自己的发现：它的错记在原项目里。
    let owner = shadow::origin(&project.root).map_or_else(|| project.clone(), |root| Project { root });
    let mut open = Vec::new();
    let mut closed = BTreeSet::new();
    for finding in findings::load_all(&owner)?.into_iter().filter(|finding| finding.milestone.is_empty() || finding.milestone == id) {
        if !finding.is_open() {
            closed.insert(if finding.source.is_empty() { finding.id } else { finding.source });
        } else if matches!(finding.class, Class::Bug | Class::Untriaged) {
            open.push(finding.id);
        }
    }
    Ok((open, closed))
}

/// 还没解决的事：分支里没通过的检查，加上没关掉的发现。空的表示没有什么在卡着。
fn outstanding(project: &Project, id: &str, effort: &Effort, open: &[String]) -> Result<Vec<String>> {
    let settled: BTreeSet<String> = findings::load_all(project)?.into_iter().filter(|finding| !matches!(finding.class, Class::Bug | Class::Untriaged)).map(|finding| finding.source).collect();
    let mut left: Vec<String> = effort.failing.iter().filter(|key| !settled.contains(&format!("eval:{key}"))).cloned().collect();
    left.extend(open.iter().cloned());
    if left.is_empty() && effort.failing.is_empty() && !effort.clean && branches::is_open(project, id) {
        left.push(t!("the branch has not passed an evaluation yet (veriport eval)", "分支还没有通过一次评估（veriport eval）").to_string());
    }
    Ok(left)
}

fn some(items: &[String]) -> String {
    let shown = items.iter().take(5).cloned().collect::<Vec<_>>().join(t!(", ", "、"));
    if items.len() > 5 { tf!("{shown} and {} more", "{shown} 等 {} 项", items.len()) } else { shown }
}

/// 研究者答复了那个事项，选的不是“先放着”。
fn released(project: &Project, question: &str) -> bool {
    rulings::load(project).get(question).is_some_and(|ruling| {
        let mut chars = ruling.decision.trim().chars();
        let leave = matches!(chars.next(), Some('B' | 'b')) && !chars.next().is_some_and(char::is_alphanumeric);
        !leave
    })
}

enum Step {
    Go,
    Refuse(String),
    Halt(u32, Vec<String>),
}

fn enter(project: &Project, id: &str) -> Result<Option<String>> {
    if let Some(reason) = halted(project, id)? {
        return Ok(Some(reason));
    }
    let (open, closed) = records(project, id)?;
    let step = edit(project, |ledger| {
        let effort = ledger.milestones.entry(id.to_string()).or_default();
        let left = outstanding(project, id, effort, &open)?;
        let known = effort.closed.len();
        effort.closed.extend(closed);
        effort.advanced |= effort.rounds > 0 && effort.closed.len() > known;
        if effort.advanced {
            (effort.idle, effort.warned) = (0, 0);
        } else if effort.rounds > 0 && !left.is_empty() && !effort.refused {
            effort.idle += 1;
        }
        (effort.advanced, effort.refused) = (false, false);
        let idle = effort.idle;
        let due = PATIENCE.iter().filter(|limit| idle >= **limit).count();
        if due > effort.warned {
            effort.warned = due;
            effort.refused = true;
            let left_text = some(&left);
            return Ok(match due {
                1 => Step::Refuse(tf!(
                    "{idle} calls in a row have brought milestone {id} no further: no check passed for the first time, there were never fewer failures than before, no finding was closed. Still open: {left_text}. Do not send the same task again. First call the triager to find the cause of these. Then call the implementer with the cause, what was already tried and why it failed, and one approach that is different. This refusal comes once; that call goes through",
                    "里程碑 {id} 连续 {idle} 次调用没有进展：没有检查第一次通过，没通过的没有比以往更少，也没有关掉新的发现。还剩：{left_text}。不要把同样的任务再交一遍。先让分类 Agent 查清原因，再把原因、已经试过的做法和它们为什么不行、以及一个不同的做法一起交给实现 Agent。这次拒绝只有一次，之后的调用会放行"
                )),
                2 => Step::Refuse(tf!(
                    "milestone {id} has now had {idle} calls without progress. Cut the work down: give the implementer exactly one of these and nothing else, with its smallest input: {left_text}. Getting one of them to pass counts as progress. This refusal comes once; if the next call brings nothing either, the milestone is marked blocked",
                    "里程碑 {id} 已经连续 {idle} 次调用没有进展。把工作拆小：只交给实现 Agent 下面其中一项，附上最小的输入，别的都不提：{left_text}。其中一项通过就算有进展。这次拒绝只有一次；下一次调用还没有进展，这个里程碑就标成受阻"
                )),
                _ => {
                    // 对照副本里不打扰研究者。
                    effort.halted = if shadow::origin(&project.root).is_some() { "-".to_string() } else { next_question(project) };
                    Step::Halt(idle, left)
                }
            });
        }
        effort.rounds += 1;
        Ok(Step::Go)
    })?;
    match step {
        Step::Go => Ok(None),
        Step::Refuse(reason) => Ok(Some(reason)),
        Step::Halt(idle, left) => {
            project.set_milestone(id, "blocked")?;
            events::record_as(
                project,
                "main",
                "milestone",
                tf!("Milestone {id} → blocked: {idle} calls without progress", "里程碑 {id} → 受阻：连续 {idle} 次调用没有进展"),
                some(&left),
                None,
            );
            if shadow::origin(&project.root).is_none() {
                ask(project, id, idle, &left)?;
            }
            halted(project, id)
        }
    }
}

/// 停下来的里程碑现在还停着时，返回理由。研究者答复了、或者卡着的事已经解决了，就放开。
pub fn halted(project: &Project, id: &str) -> Result<Option<String>> {
    let Some(effort) = load(project)?.milestones.remove(id).filter(|effort| !effort.halted.is_empty()) else { return Ok(None) };
    let copy = effort.halted == "-";
    let (open, _) = records(project, id)?;
    if (!copy && released(project, &effort.halted)) || outstanding(project, id, &effort, &open)?.is_empty() {
        edit(project, |ledger| {
            if let Some(effort) = ledger.milestones.get_mut(id) {
                effort.halted.clear();
                (effort.idle, effort.warned, effort.refused) = (0, 0, true);
            }
            Ok(())
        })?;
        project.set_milestone(id, "in_progress")?;
        return Ok(None);
    }
    Ok(Some(if copy {
        tf!(
            "milestone {id} of the shadow implementation is blocked: several calls in a row brought no progress. Leave it as it is and compare the implementation with the reference software directly for this milestone (veriport crosscheck without --peer)",
            "对照实现的里程碑 {id} 受阻：连续几次调用都没有进展。就停在这里，这个里程碑改为让实现直接和参考软件比（veriport crosscheck 不带 --peer）"
        )
    } else {
        tf!(
            "milestone {id} is blocked: several calls in a row brought no progress, and the question is before the researcher as {}. Do not work on it. Write in the ledger what was tried, then go on with whatever does not depend on it (veriport branch shows what can start). When nothing is left, run veriport report, say what is waiting for the researcher and stop",
            "里程碑 {id} 受阻：连续几次调用都没有进展，已经作为 {} 交给研究者决定。不要再做它。把试过的做法写进台账，接着做不依赖它的部分（veriport branch 列出能开始的）。没有别的可做时，运行 veriport report，说明在等研究者决定什么，然后停下",
            effort.halted
        )
    }))
}

fn next_question(project: &Project) -> String {
    let last = rulings::questions(project).iter().filter_map(|id| id[1..].parse::<u32>().ok()).max().unwrap_or(0);
    format!("Q{}", last + 1)
}

/// 在待裁决队列里加一行，“决定”页会列出来。
fn ask(project: &Project, id: &str, idle: u32, left: &[String]) -> Result<()> {
    let question = load(project)?.milestones.get(id).map(|effort| effort.halted.clone()).unwrap_or_default();
    let path = project.path(rulings::QUEUE);
    let text = fs::read_to_string(&path).unwrap_or_default();
    let row = lang::with(project.report_lang(), || {
        let clean = |text: String| text.replace(['\n', '\r'], " ").replace('|', "\\|");
        let what = clean(tf!(
            "**Milestone {id} is stuck.** The implementer was called {idle} times in a row without progress, so VeriPort marked it blocked. Still open: {}",
            "**里程碑 {id} 卡住了。** 实现 Agent 连续 {idle} 次调用没有进展，VeriPort 已把它标成受阻。还剩：{}",
            some(left)
        ));
        let choices = t!(
            "A. Try again: the count starts over. It helps to choose a different model for the implementer before the next run; B. Leave it blocked: the rest goes on without it, and the report says it did not pass",
            "A. 再试：重新计数。最好先给实现 Agent 换一个模型再启动；B. 先放着：其余的接着做，报告里写明它没有通过"
        );
        let findings: Vec<&str> = left.iter().map(String::as_str).filter(|item| rulings::kind(item) == Some(rulings::Kind::Finding)).take(5).collect();
        format!("| {question} | {what} | {choices} | {} | {} |", findings.join(", "), chrono::Local::now().format("%Y-%m-%d %H:%M"))
    });
    // 接在表格最后一行后面；没有表格就放在文件末尾。
    let mut lines: Vec<&str> = text.lines().collect();
    let at = lines.iter().rposition(|line| line.trim_start().starts_with('|')).map_or(lines.len(), |last| last + 1);
    lines.insert(at, &row);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, lines.join("\n") + "\n").with_context(|| tf!("cannot write {}", "无法写入 {}", rulings::QUEUE))
}

/// 性能 Agent 现在能不能改实现；不能时返回理由。
pub(crate) fn perf_done(project: &Project) -> Option<String> {
    let perf = load(&branches::home(project)).ok()?.perf;
    let over = perf.over.filter(|_| !perf.broken)?;
    if over <= 1.0 {
        return Some(
            t!(
                "veriport: the last evaluation already meets the contract's limits for run time and memory, so the implementation is not changed any further for speed. Record what else could be done with veriport advice new, and finish the diagnosis. If the code has changed since that evaluation, run veriport eval in the project first: editing is possible again when it shows a limit is missed or a check broke",
                "veriport：最近一次评估的用时和内存已经达到契约的要求，不再为了速度改实现。还能做的用 veriport advice new 写成建议，把诊断写完。如果代码在那次评估之后改过，先在项目里运行 veriport eval：结果超过上限或者弄坏了检查，就又可以改"
            )
            .to_string(),
        );
    }
    (perf.idle >= PERF_PATIENCE).then(|| {
        tf!(
            "veriport: {} calls of the perf agent in a row did not make the program measurably faster, so it stops here. Do not change the implementation. Write which kernel the gap is in, its cause and what was tried into benchmarks/DIAGNOSIS.md and decisions/queue.md, for the researcher to decide",
            "veriport：性能 Agent 连续 {} 次调用都没有让程序明显变快，到此为止。不要再改实现。把差距在哪个内核、原因是什么、试过什么写进 benchmarks/DIAGNOSIS.md 和 decisions/queue.md，由研究者决定",
            perf.idle
        )
    })
}

// ───────────────────────── 一次调用的时间 ─────────────────────────

/// A validator lease spans two separate hook processes. The post-hook releases
/// its own lease only. An expired/aborted run cannot block the next session.
#[derive(Serialize, Deserialize)]
struct Validation {
    id: String,
    run: String,
    expires: u64,
    milestone: String,
}

const VALIDATIONS: &str = "veriport/.validations.busy";

fn active_validations(project: &Project) -> Result<Vec<Validation>> {
    let path = project.path(VALIDATIONS);
    if !path.try_exists()? { return Ok(Vec::new()) }
    let mut list: Vec<Validation> = serde_json::from_slice(&fs::read(path)?)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    list.retain(|item| {
        if item.expires <= now { return false }
        if item.run.is_empty() || !crate::owners::plain(&item.run) { return true }
        let Some(parent) = project.root.parent() else { return true };
        !parent.join(crate::launch::RUNS_DIR).join(format!("{}.exit", item.run)).exists()
    });
    Ok(list)
}

pub(crate) fn require_idle_validators(project: &Project, milestone: Option<&str>) -> Result<()> {
    if active_validations(project)?.iter().any(|v| milestone.is_none_or(|m| v.milestone.is_empty() || v.milestone == m)) {
        anyhow::bail!("{}", t!("Validators are still working. Wait for their handoff before sealing", "仍有验证任务，等它们交回后再封存"));
    }
    Ok(())
}

pub fn validation_hook(project: &Project, description: &str, call: &str, after: bool) -> Result<()> {
    let home = branches::home(project);
    let _gate = home.exclusive("validation-gate")?;
    let mut list = active_validations(&home)?;
    let run = std::env::var(events::RUN_ENV).unwrap_or_default();
    let id = crate::lock::hash_bytes(format!("{run}\n{call}\n{description}").as_bytes());
    if after {
        list.retain(|v| v.id != id);
    } else {
        let profile = crate::environment::route(&home.root)?.profile;
        let limit = profile.max_parallel_validators;
        anyhow::ensure!(list.len() < limit, "{}", t!("A validator is active. Wait for it to return", "已有验证任务正在进行，请等它交回"));
        let words: Vec<_> = description.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-').collect();
        let named: Vec<_> = home.milestones()?.into_iter().filter(|m| words.contains(&m.id.as_str())).map(|m| m.id).collect();
        let milestone = if crate::lock::is_locked(&home) {
            anyhow::ensure!(named.len() == 1, "{}", t!("Name one milestone ID in the validator description", "验证任务描述中须给出一个里程碑编号"));
            let plan = branches::plan(&home, branches::limit())?;
            let id = &named[0];
            anyhow::ensure!(branches::preparation_window(&plan, profile.validation_lookahead).contains(id) || home.state()?.milestones.get(id).is_some_and(|s| s == "passed"),
                "{}", tf!("{id} is not ready for validation yet. Follow veriport branch", "{id} 尚未到验证时间，请按 veriport branch 调度"));
            anyhow::ensure!(!list.iter().any(|item| item.milestone == *id), "{id} already has a validator");
            id.clone()
        } else { String::new() };
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let expires = now + role_limit().map_or(86400, |limit| limit.as_secs().saturating_add(300));
        list.push(Validation { id, run, expires, milestone });
    }
    crate::storage::atomic(&home.path(VALIDATIONS), &serde_json::to_vec(&list)?)
}

fn role_limit() -> Option<Duration> {
    let minutes = std::env::var(ROLE_MINUTES_ENV).ok().and_then(|text| text.trim().parse::<f64>().ok()).filter(|minutes| minutes.is_finite() && *minutes >= 0.0).unwrap_or(f64::from(ROLE_MINUTES));
    (minutes > 0.0).then(|| Duration::from_secs_f64(minutes * 60.0))
}

/// 这一次角色调用（`call` 是它的编号）用完时间了没有。第一次见到这个编号时开始计时。
///
/// 时间到了不直接结束进程：拒绝它的工具调用，它还能说清楚做到哪里、什么没试通，这正是下一次调用要用的。
pub fn overdue(role: &str, call: &str) -> Option<String> {
    let limit = role_limit()?;
    let name: String = call.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(100).collect();
    if name.is_empty() {
        return None;
    }
    let dir = std::env::temp_dir().join("veriport-calls");
    let path = dir.join(name);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    if let Ok(text) = fs::read_to_string(&path) {
        let began = Duration::from_secs(text.trim().parse().ok()?);
        return (now.saturating_sub(began) >= limit).then(|| {
            tf!(
                "veriport: this call of the {role} agent has used its {:.0} minutes, and no further tool calls are run. What you wrote is kept. End your turn now with a hand-off: what is done, what still fails, what you tried that did not work and why, and the next step",
                "veriport：{role} 这次调用的 {:.0} 分钟已经用完，不再执行工具调用。写下的内容都还在。现在就结束这一轮，并交代清楚：做完了什么、还有什么不过、试过哪些行不通的做法和原因、下一步是什么",
                limit.as_secs_f64() / 60.0
            )
        });
    }
    fs::create_dir_all(&dir).ok()?;
    sweep(&dir);
    let _ = fs::OpenOptions::new().write(true).create_new(true).open(&path).and_then(|mut file| write!(file, "{}", now.as_secs()));
    None
}

/// 两天以前的计时记号不会再用到。
fn sweep(dir: &Path) {
    let old = Duration::from_secs(2 * 24 * 3600);
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.metadata().and_then(|meta| meta.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > old)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}
