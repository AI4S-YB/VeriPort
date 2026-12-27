//! 以前通过、现在不通过的检查：在哪两份快照之间坏的，这中间实现改了什么。
//!
//! 只是给定位原因的人（分诊 Agent、实现 Agent、研究者）一个起点，不影响结论，也不替代分类：
//! 改动里有原因的线索，不等于改动就是原因。

use std::collections::BTreeMap;

use anyhow::Result;

use crate::attest::{self, ATTESTATIONS_DIR};
use crate::{accepted, branches};
use crate::findings::{self, under_symptom};
use crate::history::{self, Change, Snapshot};
use crate::project::Project;

/// 在同样两份快照之间坏掉的若干项检查。
#[derive(Debug, Clone)]
pub struct Regression {
    /// 检查的标识（[`crate::eval::CheckResult::key`]）和给人看的名字。
    pub checks: Vec<(String, String)>,
    /// 最后一次通过时的快照。
    pub good: Snapshot,
    /// 之后第一次不通过时的快照；那次评估还没有快照时为空，此时和工作区比。
    pub bad: Option<String>,
    /// 这中间实现的改动。
    pub changes: Vec<Change>,
}

impl Regression {
    /// 看具体改了哪些行的命令。实现没有变化时没有可看的。
    pub fn diff_command(&self) -> Option<String> {
        let bad = self.bad.as_deref().map(history::short).unwrap_or_default();
        let mut paths: Vec<String> = Vec::new();
        for change in &self.changes {
            // 只写到第一级，免得文件多时命令太长；tests/ 下面只有一部分是实现，写全。
            let path = match change.path.split_once('/') {
                Some((top, _)) if top != "tests" => top,
                _ => change.path.as_str(),
            };
            let quoted = if path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c)) { path.to_string() } else { format!("'{}'", path.replace('\'', "'\\''")) };
            if !paths.contains(&quoted) {
                paths.push(quoted);
            }
        }
        (!paths.is_empty()).then(|| format!("git diff {}{}{bad} -- {}", history::short(&self.good.id), if bad.is_empty() { "" } else { " " }, paths.join(" ")))
    }

    /// 实现没有变，检查却从通过变成不通过。
    pub fn same_code() -> &'static str {
        t!(
            "the implementation is the same in both, so look for a result that varies from run to run, or a change in the environment",
            "两次的实现一样，应当查每次运行结果是否不同，或者环境有没有变"
        )
    }

    fn note(&self) -> String {
        let when = tf!("This check passed before, last in snapshot {} ({}).", "这项检查以前通过，最后一次是快照 {}（{}）。", history::short(&self.good.id), self.good.when());
        if self.changes.is_empty() {
            return format!("{when} {}", tf!("Since then {}.", "之后{}。", Self::same_code()));
        }
        let files: Vec<String> = self.changes.iter().take(20).map(|change| format!("`{}`", change.path)).collect();
        let more = if self.changes.len() > files.len() { t!(", …", "……") } else { "" };
        format!(
            "{when} {}",
            tf!(
                "Implementation files changed between it and the first failure: {}{more}. `veriport history --regressions` gives the two snapshots to compare.",
                "从它到第一次不通过，实现改了：{}{more}。用 `veriport history --regressions` 看该比较哪两份快照。",
                files.join(t!(", ", "、"))
            )
        )
    }
}

/// 最近一次结果是不通过、而以前通过过的检查。没有快照的评估不能用来比较，跳过。
///
/// 研究者已接受的差异，以及还没有合并的里程碑的检查，不算。
pub fn find(project: &Project) -> Result<Vec<Regression>> {
    let mut evaluations = attest::load_all(project)?.0;
    if evaluations.iter().all(|item| item.body.outcome.build_ok && item.body.outcome.failed().is_empty()) {
        return Ok(Vec::new());
    }
    // 每次评估存下证明之后紧接着存快照，所以证明文件是在哪份快照里新增的，那份就是它评估的代码。
    let mut snapshots = history::list(project, 0)?;
    snapshots.reverse();
    let saved_in = |file: &str| snapshots.iter().position(|snapshot| snapshot.changes.iter().any(|change| change.path.strip_prefix(ATTESTATIONS_DIR).and_then(|rest| rest.strip_prefix('/')) == Some(file)));
    // 评估时间精确到秒，同一秒里的按快照的先后；还没有快照的是正在记录的这一次，排在最后。
    evaluations.sort_by_cached_key(|item| (item.body.evaluated_at.clone(), saved_in(&item.file).unwrap_or(usize::MAX)));

    let waivers = accepted::load(project)?;
    let later = branches::not_due(project);
    // 每项检查最近一次的结果。只看最后一次评估不行：本地评估里没有留出数据的检查。
    let mut latest: BTreeMap<String, (bool, String)> = BTreeMap::new();
    for item in &evaluations {
        let outcome = &item.body.outcome;
        for result in &outcome.results {
            let place = if result.case.is_empty() { String::new() } else { format!("{} · ", result.case) };
            let fine = result.passed || waivers.covers(result).is_some() || later.contains(&result.milestone);
            latest.insert(result.key(), (fine, format!("{place}{} · {}", result.layer.label(), result.name)));
        }
        if outcome.build_ok {
            // 构建成功时没有这一项。
            latest.retain(|key, _| key != crate::eval::BUILD_KEY);
        }
    }
    latest.retain(|_, (passed, _)| !*passed);
    if latest.is_empty() {
        return Ok(Vec::new());
    }

    let evaluated: Vec<(&Snapshot, &crate::eval::EvalOutcome)> = evaluations.iter().filter_map(|item| Some((&snapshots[saved_in(&item.file)?], &item.body.outcome))).collect();

    let mut found: Vec<Regression> = Vec::new();
    for (key, (_, name)) in latest {
        let Some(at) = evaluated.iter().rposition(|(_, outcome)| outcome.status(&key) == Some(true)) else { continue };
        let good = evaluated[at].0;
        let bad = evaluated[at + 1..].iter().find(|(_, outcome)| outcome.status(&key) == Some(false)).map(|(snapshot, _)| snapshot.id.clone());
        match found.iter_mut().find(|one| one.good.id == good.id && one.bad == bad) {
            Some(same) => same.checks.push((key, name)),
            None => {
                let mut changes = match &bad {
                    Some(bad) => history::compare(project, &good.id, bad)?,
                    None => history::since(project, &good.id)?,
                };
                changes.retain(|change| change.implementation);
                found.push(Regression { checks: vec![(key, name)], good: good.clone(), bad, changes });
            }
        }
    }
    Ok(found)
}

/// 把线索写进刚为这些检查新建的发现记录，分诊 Agent 打开就能看到。
pub fn annotate(project: &Project, regressions: &[Regression], created: &[String]) -> Result<()> {
    for finding in findings::load_all(project)?.iter().filter(|finding| created.contains(&finding.id)) {
        let Some(key) = finding.source.strip_prefix("eval:") else { continue };
        if let Some(regression) = regressions.iter().find(|one| one.checks.iter().any(|(check, _)| check == key)) {
            let text = std::fs::read_to_string(&finding.path)?;
            std::fs::write(&finding.path, under_symptom(&text, &regression.note()))?;
        }
    }
    Ok(())
}
