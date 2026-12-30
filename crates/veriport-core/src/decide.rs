//! 等研究者决定的事，汇总成一张表，给命令行和界面的“决定”页共用。
//!
//! 能做什么决定、谁能做，规则都在 [`crate::rulings`] 和 [`crate::lock`]；这里只负责列出来，
//! 以及在记下决定时核对编号确实存在、写一条事件。

use std::fs;
use std::path::PathBuf;

use anyhow::{bail, Result};

use crate::events;
use crate::project::Project;
use crate::rulings::{self, Kind, Ruling};
use crate::worth::{self, Gate};
use crate::{advice, findings, lock, refissue};

mod snippets;
pub use snippets::{Line, Snippet};

/// 按需打开的一份记录及其引用的项目文件。列表刷新时不扫描源码。
#[derive(Debug, serde::Serialize)]
pub struct Review {
    pub path: String,
    pub text: String,
    pub snippets: Vec<Snippet>,
}

/// 一个可以选的决定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// 记进 `decisions/rulings.json` 的内容。
    pub key: String,
    pub label: String,
    /// 选了会怎样。
    pub means: String,
}

/// 一件要研究者决定的事。
#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    /// 做决定要看的内容：名称和正文，空的已经去掉。
    pub facts: Vec<(&'static str, String)>,
    /// 证据在 facts 中的位置，界面无需根据译文判断。
    pub evidence_index: Option<usize>,
    /// 空表示选项没有写成能识别的样子，要研究者自己写。
    pub choices: Vec<Choice>,
    pub ruling: Option<Ruling>,
    /// 记录所在的文件。
    pub path: PathBuf,
}

impl Item {
    fn with_evidence(mut self, label: &'static str, evidence: String) -> Self {
        if !evidence.trim().is_empty() {
            self.evidence_index = Some(self.facts.len());
            self.facts.push((label, evidence));
        }
        self
    }

    /// An opaque token for the exact item, available options and last ruling
    /// shown when an editor was opened. It never serves as authorization.
    pub fn revision(&self) -> String {
        lock::hash_bytes(format!("{self:?}").as_bytes())
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            Kind::Worth => t!("Whether to rewrite", "值不值得重写"),
            Kind::Question => t!("Pending decision", "待裁决事项"),
            Kind::Finding => t!("Classification of a difference", "差异的归类"),
            Kind::Issue => t!("Issue in the reference software", "参考软件自身的问题"),
            Kind::Advice => t!("Advice", "建议"),
        }
    }

    /// 已经记下的决定，用选项的名称显示。
    pub fn decided(&self) -> Option<&str> {
        let ruling = self.ruling.as_ref()?;
        Some(self.choices.iter().find(|choice| choice.key == ruling.decision).map_or(ruling.decision.as_str(), |choice| choice.label.as_str()))
    }
}

/// 固定选项的名称和后果。
fn choices(id: &str) -> Vec<Choice> {
    let text = |key: &str| match key {
        "proceed" => (t!("Rewrite anyway", "仍然重写"), t!("the workflow may go on to the contract", "流程可以继续到起草契约")),
        "stop" => (t!("Do not rewrite", "不重写"), t!("the project ends here", "项目到此为止")),
        "keep" => (t!("Keep as is", "保持一致"), t!("Use the reference behavior as the target, including this limitation.", "继续以参考软件的行为为准，保留这项限制。")),
        "fix" => (t!("Correct it", "改正"), t!("Depart from the reference here. Supply a new expected result to test the fix.", "允许这里与参考软件不同。你需要提供新的预期结果来验证修复。")),
        "upstream" => (t!("Keep and report", "保持并上报"), t!("Keep the behavior and contact the authors yourself. Nothing is sent automatically.", "保留这一行为，由你向原作者报告。系统不会自动发送。")),
        "accept" => (t!("Accept", "采纳"), t!("recorded as work to do; nothing is changed by itself", "记为要做的事，不会自动改动实现")),
        "decline" => (t!("Decline", "不采纳"), t!("recorded as not to be done", "记为不做")),
        "acceptable" => (t!("Acceptable difference", "可接受的差异"), t!("the difference may stay", "这个差异可以保留")),
        "reference-defect" => (t!("Defect of the reference", "参考实现的缺陷"), t!("the reference software is wrong here, not the port", "错的是参考软件，不是移植")),
        "bug" => (t!("Bug in the port", "移植的错误"), t!("it has to be fixed", "必须修好")),
        _ => ("", ""),
    };
    rulings::choices(id)
        .iter()
        .map(|key| {
            let (label, means) = text(key);
            Choice { key: key.to_string(), label: label.to_string(), means: means.to_string() }
        })
        .collect()
}

/// 把一格“选项”拆成一个个选项。只认从 A 起依次标号的写法（`A. … B. …`、`(a) … (b) …`），
/// 认不出就返回空表：宁可让研究者自己写，也不猜。
fn options(text: &str) -> Vec<Choice> {
    let text = text.trim();
    let marker = |letter: char, from: usize| -> Option<(usize, usize)> {
        text[from..].char_indices().filter(|(_, c)| *c == letter).find_map(|(at, _)| {
            let (start, end) = (from + at, from + at + letter.len_utf8());
            let before = text[..start].chars().next_back();
            let after = text[end..].chars().next()?;
            let clear = before.is_none_or(|c| c.is_whitespace() || "。；;.，,、（(：:/>*".contains(c));
            if !clear || !".)）:：、．".contains(after) {
                return None;
            }
            // 括号和加粗记号属于标号，不属于前一个选项。
            let start = text[..start].trim_end_matches(['(', '（', '*']).len();
            Some((start, end + after.len_utf8()))
        })
    };
    for first in ['A', 'a'] {
        let mut marks: Vec<(char, usize, usize)> = Vec::new();
        let mut letter = first;
        while let Some((start, end)) = marker(letter, marks.last().map_or(0, |mark| mark.2)) {
            marks.push((letter, start, end));
            letter = (letter as u8 + 1) as char;
            if !letter.is_ascii_alphabetic() {
                break;
            }
        }
        if marks.len() < 2 || marks[0].1 != 0 {
            continue;
        }
        return marks
            .iter()
            .enumerate()
            .map(|(index, (letter, _, end))| {
                let stop = marks.get(index + 1).map_or(text.len(), |next| next.1);
                let body = text[*end..stop].trim().trim_end_matches([';', '；', '/']).replace("**", "").trim().to_string();
                Choice { key: format!("{letter}. {body}").trim().to_string(), label: letter.to_string(), means: body }
            })
            .collect();
    }
    Vec::new()
}

/// 表格的一行拆成格，`\|` 不算分隔。
fn cells(line: &str) -> Vec<String> {
    let inner = line.trim().trim_start_matches('|');
    let mut cells = vec![String::new()];
    let mut escaped = false;
    for c in inner.chars() {
        match c {
            '|' if !escaped => cells.push(String::new()),
            '|' => {
                let cell = cells.last_mut().expect("至少有一格");
                cell.pop();
                cell.push('|');
            }
            _ => cells.last_mut().expect("至少有一格").push(c),
        }
        escaped = c == '\\' && !escaped;
    }
    if cells.last().is_some_and(|cell| cell.trim().is_empty()) {
        cells.pop();
    }
    cells.into_iter().map(|cell| cell.trim().to_string()).collect()
}

fn questions(project: &Project) -> Vec<Item> {
    let duplicates=rulings::duplicates(project);
    let mut items = Vec::new();
    for (id,line) in rulings::decision_rows(project) {
        let row=cells(&line);
        // 格数比表头多，说明正文里有没转义的竖线，分不清哪格是选项：整行原样给人看。
        let (question, choices, related) = if row.len() > 5 {
            (row[1..].join(" | "), String::new(), String::new())
        } else {
            let cell = |index: usize| row.get(index).cloned().unwrap_or_default();
            (cell(1), cell(2), cell(3))
        };
        let parsed = options(&choices);
        // 问题常以加粗的一句开头，拿它当标题。
        let (title, detail) = match question.strip_prefix("**").and_then(|rest| rest.split_once("**")) {
            Some((title, detail)) => (title.trim().to_string(), detail.trim().replace("**", "")),
            None => (question.replace("**", ""), String::new()),
        };
        let shown = if parsed.is_empty() { choices.replace("**", "") } else { String::new() };
        items.push(Item {
            kind: Kind::Question,
            title: if duplicates.contains_key(&id){tf!("Duplicate ID {id} · {title}","重复编号 {id} · {title}")}else if title.is_empty() { id.clone() } else { title },
            facts: facts([("", detail), (t!("Options", "选项"), shown), (t!("Related", "相关"), related)]),
            evidence_index: None,
            choices: parsed,
            ruling: None,
            path: project.path(rulings::QUEUE),
            id,
        });
    }
    items
}

fn facts<const N: usize>(all: [(&'static str, String); N]) -> Vec<(&'static str, String)> {
    all.into_iter().filter(|(_, text)| !text.trim().is_empty()).collect()
}

/// 要研究者决定的全部事项，已经决定的也在内（`ruling` 不为空）。
pub fn items(project: &Project) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    if let Some(worth) = worth::load(project)? {
        // 契约批准之后，这道关口已经过去了。
        if !lock::is_locked(project) && matches!(worth::gate(project)?, Gate::Hold | Gate::Proceed(_) | Gate::Stopped(_)) {
            let ruling = match worth::gate(project)? {
                Gate::Proceed(ruling) | Gate::Stopped(ruling) => Some(ruling),
                _ => None,
            };
            items.push(Item {
                id: worth::RULING_ID.to_string(),
                kind: Kind::Worth,
                title: tf!("The profiler's assessment: {}", "画像的判断：{}", worth.value().label()),
                facts: facts([
                    ("", worth.because()),
                    (t!("Maintenance", "维护"), worth.maintenance_evidence.clone()),
                    (t!("Efficiency", "效率"), worth.efficiency_evidence.clone()),
                    (t!("Note", "备注"), worth.note.clone()),
                ]),
                choices: choices(worth::RULING_ID),
                evidence_index: None,
                ruling,
                path: project.path(worth::FILE),
            });
        }
    }
    items.extend(questions(project));
    for finding in findings::load_all(project)?.into_iter().filter(|finding| finding.awaits_ruling() || finding.ruling.is_some()) {
        items.push(Item {
            kind: Kind::Finding,
            facts: facts([
                (t!("Proposed", "拟归为"), finding.declared.label().to_string()),
                (t!("Affected", "影响"), if finding.affected == 0 { String::new() } else { finding.impact() }),
                (t!("Reproduce", "复现"), finding.repro.clone()),
                (t!("Separate decisions","需分别裁定"),finding.related_checks.iter().map(|(key,id)|format!("{id} = {key}")).collect::<Vec<_>>().join("\n")),
            ]),
            choices: choices(&finding.id),
            evidence_index: None,
            title: finding.title,
            ruling: finding.ruling,
            path: finding.path,
            id: finding.id,
        }.with_evidence(t!("Evidence", "证据"), finding.evidence));
    }
    for issue in refissue::load_all(project)? {
        items.push(Item {
            kind: Kind::Issue,
            facts: facts([
                (t!("Who is affected", "影响范围"), issue.impact.clone()),
                (
                    t!("Results", "科学结果"),
                    match issue.affects_results.as_str() {
                        "yes" | "true" => t!("Reported to affect results in normal use", "记录指出，正常使用时会影响结果"),
                        "no" | "false" => t!("Reported to have no effect in normal use", "记录指出，正常使用时不影响结果"),
                        _ => t!("Effect on results is unknown", "是否影响结果尚不清楚"),
                    }
                    .to_string(),
                ),
                (t!("Handling", "当前处理"), format!("{} · {}", issue.kind_label(), issue.handling_label())),
                (t!("Related", "关联事项"), issue.related.clone()),
                (t!("Check record", "记录待核对"), issue.problems.join("\n")),
            ]),
            evidence_index: None,
            choices: choices(&issue.id),
            title: issue.title,
            ruling: None,
            path: issue.path,
            id: issue.id,
        }.with_evidence(t!("Evidence", "证据"), issue.evidence));
    }
    // 做完了的、不改变结果而已经安排上的，不用再决定。
    for advice in advice::load_all(project)?.into_iter().filter(|advice| advice.status == "proposed" || !advice.decided_by.is_empty()) {
        items.push(Item {
            kind: Kind::Advice,
            facts: facts([
                (t!("Output", "输出"), advice.effect.label().to_string()),
                (t!("Gain", "收益"), advice.gain.clone()),
                (t!("Cost", "代价"), advice.cost.clone()),
            ]),
            evidence_index: None,
            choices: choices(&advice.id),
            title: advice.title,
            ruling: None,
            path: advice.path,
            id: advice.id,
        }.with_evidence(t!("Basis", "依据"), advice.basis));
    }
    let mut decided = rulings::load(project);
    for item in items.iter_mut().filter(|item| item.kind != Kind::Worth && item.ruling.is_none()) {
        item.ruling = decided.remove(&item.id);
    }
    Ok(items)
}

/// Only the selected item's own record and citations may be read. The caller
/// supplies an ID and a revision, never a path or a search expression.
pub fn review(project: &Project, id: &str, revision: &str) -> Result<Review> {
    let mut matches = items(project)?.into_iter().filter(|item| item.id == id && item.revision() == revision);
    let Some(item) = matches.next().filter(|_| matches.next().is_none()) else {
        bail!("{}", t!("The record changed or is ambiguous. Reopen it from the list.", "记录已变更或编号重复，请从列表重新打开。"));
    };
    let path = item.path.strip_prefix(&project.root)?.to_string_lossy().replace('\\', "/");
    let file = crate::storage::check_path(&project.root, &path)?;
    anyhow::ensure!(file == item.path && file.is_file(), "{}", t!("Cannot open this record.", "无法打开这份记录。"));
    let text = fs::read_to_string(file)?;
    let snippets = item.evidence_index.map(|i| snippets::load(project, &item.facts[i].1)).unwrap_or_default();
    Ok(Review { path, text, snippets })
}

/// 记下研究者的决定，并写进时间线。返回事项的标题和记下的内容。
/// 只由研究者自己操作的入口调用：终端里的 `veriport decide`（Agent 运行会被守卫拦下）和界面上的按钮。
pub fn record(project: &Project, actor: &str, id: &str, decision: &str, by: &str, note: &str) -> Result<(String, Ruling)> {
    record_reviewed(project, actor, id, decision, by, note, None)
}

pub fn record_reviewed(project: &Project, actor: &str, id: &str, decision: &str, by: &str, note: &str, revision: Option<&str>) -> Result<(String, Ruling)> {
    let title = match rulings::kind(id) {
        Some(Kind::Issue) => refissue::load_all(project)?.into_iter().find(|issue| issue.id == id).map(|issue| issue.title),
        Some(Kind::Advice) => advice::load_all(project)?.into_iter().find(|advice| advice.id == id).map(|advice| advice.title),
        Some(Kind::Finding) => findings::load_all(project)?.into_iter().find(|finding| finding.id == id).map(|finding| finding.title),
        Some(Kind::Question) => rulings::questions(project).iter().any(|known| known == id).then(|| t!("pending decision", "待裁决事项").to_string()),
        Some(Kind::Worth) => worth::load(project)?
            .map(|worth| tf!("whether to rewrite; the profiler's assessment: {}", "值不值得重写：画像判断{}", worth.value().label())),
        None => None,
    };
    let Some(title) = title else {
        bail!("{}", tf!("no issue, advice, finding or pending decision with id {id} (veriport issue list / advice list / finding list, decisions/queue.md); W can only be decided after the profiler has recorded the assessment of the value of rewriting", "没有编号为 {id} 的问题、建议、发现或待裁决事项（veriport issue list / advice list / finding list，decisions/queue.md）；W 要等画像记下重写价值的评估之后才能决定"));
    };
    let ruling = rulings::decide_reviewed(project, id, decision, by, note, revision)?;
    events::record_as(
        project,
        actor,
        "decide",
        tf!("Researcher's decision on {id}: {}", "研究者对 {id} 的决定：{}", ruling.decision),
        tf!("{title}; decided by {}", "{title}；决定人 {}", ruling.by),
        None,
    );
    Ok((title, ruling))
}

/// 契约草案写好了、还没有批准：批准前要看的要点。
#[derive(Debug, Clone)]
pub struct Draft {
    pub reference: String,
    pub facts: Vec<(&'static str, String)>,
    pub path: PathBuf,
}

/// 一行一条；太多时只列前几条，其余的看原文。
fn listed(lines: &[String]) -> String {
    const SHOWN: usize = 6;
    let mut text: Vec<String> = lines.iter().take(SHOWN).map(|line| if lines.len() > 1 { format!("· {line}") } else { line.clone() }).collect();
    if lines.len() > SHOWN {
        text.push(tf!("… and {} more, see the file", "……还有 {} 条，见原文", lines.len() - SHOWN));
    }
    text.join("\n")
}

/// 有没有等着批准的契约草案。`lock::approve` 会拒绝的（没写完、没评估、停在关口）都不算。
pub fn draft(project: &Project) -> Result<Option<Draft>> {
    if lock::is_locked(project) {
        return Ok(None);
    }
    let contract = project.contract()?;
    let milestones = project.milestones()?;
    let gate = worth::gate(project)?;
    if contract.reference.name.is_empty() || milestones.is_empty() || gate.blocks() || (matches!(gate, Gate::NotAssessed) && contract.rationale.is_empty()) {
        return Ok(None);
    }
    Ok(Some(Draft {
        // 版本有时是一整串校验值，那就只写名称。
        reference: match contract.reference.version.as_str() {
            version if version.chars().count() <= 24 => format!("{} {version}", contract.reference.name).trim().to_string(),
            _ => contract.reference.name.clone(),
        },
        facts: facts([
            (t!("In scope", "范围内"), listed(&contract.scope.included)),
            (t!("Left out", "不做"), listed(&contract.scope.excluded)),
            (
                t!("Milestones", "里程碑"),
                listed(&milestones.iter().map(|milestone| format!("{} {}", milestone.id, milestone.title).trim().to_string()).collect::<Vec<_>>()),
            ),
            (
                t!("Thresholds", "验收标准"),
                tf!(
                    "agreement on holdout data ≥ {}; run time ≤ {}× and memory ≤ {}× the reference software; open bugs ≤ {}",
                    "留出数据一致率 ≥ {}；用时 ≤ 参考软件的 {} 倍，内存 ≤ {} 倍；未修复的错误 ≤ {}",
                    crate::report::percent(contract.acceptance.holdout_concordance),
                    contract.acceptance.time_ratio,
                    contract.acceptance.memory_ratio,
                    contract.acceptance.max_open_bugs
                ),
            ),
            (
                t!("Looser than the default", "比默认宽松"),
                listed(&crate::relaxed::list(project)?.iter().map(crate::relaxed::Relaxed::text).collect::<Vec<_>>()),
            ),
            (t!("Performance", "性能条件"), contract.performance.text().unwrap_or_default()),
            (t!("May change results", "允许改变结果"), listed(&contract.performance.allowed_result_changes)),
        ]),
        path: project.path("veriport/contract.yaml"),
    }))
}

/// 批准并锁定契约，写进时间线。返回锁定的文件数。
pub fn approve(project: &Project, actor: &str, by: &str) -> Result<usize> {
    // 没有评估过值不值得重写，就不批准契约。老项目（契约里写着 rationale）不受影响。
    if matches!(worth::gate(project)?, Gate::NotAssessed) && project.contract()?.rationale.is_empty() {
        bail!("{}", t!("whether it is worth rewriting is not yet assessed: have the profiler run veriport worth set first, then approve the contract", "还没有评估值不值得重写：先由画像 Agent 运行 veriport worth set，再批准契约"));
    }
    crate::relaxed::require_science(project, actor)?;
    let relaxed: Vec<String> = crate::relaxed::list(project)?.iter().map(crate::relaxed::Relaxed::text).collect();
    let lock = lock::approve(project, by)?;
    let files = lock.contract.map(|contract| contract.files.len()).unwrap_or(0);
    events::record_as(
        project,
        actor,
        "approve",
        t!("Contract approved and locked", "契约批准并锁定"),
        match relaxed.is_empty() {
            true => tf!("approved by {by}, {files} files", "批准人 {by}，{files} 个文件"),
            false => tf!("approved by {by}, {files} files. Looser than the default: {}", "批准人 {by}，{files} 个文件。比默认宽松：{}", relaxed.join(t!("; ", "；"))),
        },
        None,
    );
    crate::history::record(project, crate::history::Kind::Approve, by, None);
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<String> {
        options(text).into_iter().map(|choice| choice.key).collect()
    }

    #[test]
    fn lettered_options_are_split_and_anything_else_is_left_to_the_researcher() {
        assert_eq!(keys("A. 逐字节复现（契约现在的写法）。B. 另行定义；C. 增加 `--genome` 参数"), ["A. 逐字节复现（契约现在的写法）。", "B. 另行定义", "C. 增加 `--genome` 参数"]);
        assert_eq!(keys("(a) keep it; (b) raise the limit to 2.5 B"), ["a. keep it", "b. raise the limit to 2.5 B"]);
        assert_eq!(keys("**A.** keep / **B.** change"), ["A. keep", "B. change"]);
        assert_eq!(keys("A. `>= 1000`。B. `> 1000`"), ["A. `>= 1000`。", "B. `> 1000`"]);
        assert!(keys("按可执行脚本计入，或按注释严格大于").is_empty());
        assert!(keys("保持现状。方案 A. 甲 B. 乙").is_empty());
        assert!(keys("A. only one").is_empty());
        assert!(keys("").is_empty());
    }

    #[test]
    fn table_cells_keep_escaped_bars() {
        assert_eq!(cells(r"| Q1 | a \| b | A. x | | 2026 |"), ["Q1", "a | b", "A. x", "", "2026"]);
        assert_eq!(cells("| Q1 | open"), ["Q1", "open"]);
    }
}
