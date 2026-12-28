//! 研究者接受的差异。
//!
//! 有的检查注定过不了（例如参考软件打印了自己的内存地址），而它的用例已经封存，不能改。
//! 研究者对这项检查的发现裁决为“可接受”或“参考实现的缺陷”之后，它不再挡住评估和合并，
//! 但始终单独列出，不算通过。
//!
//! 接受的是研究者当时看到的那种程度：不一致的记录比裁决时多了，就重新算作失败，
//! 否则一次接受会让这项检查以后什么都查不出来。只认 `veriport decide` 记下的决定。

use std::collections::BTreeMap;

use anyhow::Result;
use chrono::{DateTime, FixedOffset};

use crate::attest::{self, Verified};
use crate::eval::{CheckResult, EvalOutcome};
use crate::findings::{self, Class, Status};
use crate::project::Project;
use crate::rulings::Ruling;

/// 研究者对一项检查的接受。
#[derive(Debug, Clone)]
pub struct Waiver {
    pub finding: String,
    pub class: Class,
    pub ruling: Ruling,
    /// 裁决时最近一次评估里的程度。那之前没有这项检查的失败记录时为空，这样的接受不生效。
    pub seen: Option<Extent>,
}

/// 一项检查不一致到什么程度。
#[derive(Debug, Clone, PartialEq, Eq,serde::Serialize,serde::Deserialize)]
pub struct Extent {
    /// 不一致的记录数。
    pub off: u64,
    /// 不按记录计数的检查（阶段计数等）看首个分歧的阶段。
    pub stage: String,
}

impl Extent {
    fn of(result: &CheckResult) -> Self {
        Self { off: result.total.saturating_sub(result.matched), stage: result.stage.clone() }
    }

    fn within(&self, seen: &Extent) -> bool {
        self.off <= seen.off && (self.off > 0 || self.stage == seen.stage)
    }
}

/// 检查的标识（[`CheckResult::key`]）→ 对它的接受。
#[derive(Debug, Clone, Default)]
pub struct Waivers {
    checks: BTreeMap<String, Waiver>,
    /// 研究者决定保持原样的参考软件问题（R0001）。照原样复现这些问题的科学检验不再另外裁决。
    issues: BTreeMap<String, Waiver>,
}

/// 一项没有通过、但研究者接受了的检查。
#[derive(Debug, Clone)]
pub struct Accepted {
    pub result: CheckResult,
    pub waiver: Waiver,
}

/// 没通过的检查分成两份。
#[derive(Debug, Clone, Default)]
pub struct Judged {
    pub failed: Vec<CheckResult>,
    pub accepted: Vec<Accepted>,
}

fn time(text: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(text).ok()
}

pub(crate) fn scope(project:&Project,key:&str)->Result<String>{
    let case=key.split('/').next().unwrap_or_default();
    let locked=crate::lock::load(project)?;
    let mut selected=BTreeMap::new();
    for (path,hash) in &locked.evidence{
        if path==crate::checks::CANDIDATE_FILE || (path.starts_with("tests/acceptance/cases/") &&
            crate::checks::load_where(&project.root,|rel|rel==path)?.iter().any(|c|c.id==case)){
            selected.insert(path,hash);
        }
    }
    Ok(crate::lock::hash_bytes(&serde_json::to_vec(&(attest::contract_hash(project)?,selected))?))
}

pub(crate) fn extent(attestations:&[Verified],key:&str,ruling:&Ruling)->Option<Extent>{
    let ruled=time(&ruling.at)?;
    attestations.iter()
        .filter_map(|item| Some((time(&item.body.evaluated_at).filter(|at| *at <= ruled)?, item)))
        .filter_map(|(at, item)| Some((at, item.body.outcome.results.iter().find(|result| !result.passed && result.key() == key)?)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, result)| Extent::of(result))
}

/// 分支和对照副本里没有研究者的决定，看主项目的。
fn home(project: &Project) -> Project {
    let main = crate::branches::home(project);
    match crate::shadow::origin(&main.root) {
        Some(root) => Project { root },
        None => main,
    }
}

pub fn load(project: &Project) -> Result<Waivers> {
    let home = home(project);
    if crate::rulings::load(&home).is_empty() {
        return Ok(Waivers::default());
    }
    load_with(&home, &attest::load_all(&home)?.0)
}

/// 同上，用已经读出来的评估证明。
pub fn load_with(project: &Project, attestations: &[Verified]) -> Result<Waivers> {
    // 同一项检查可能先后有几条发现，以最后一次裁决为准。
    let mut latest: BTreeMap<String, Waiver> = BTreeMap::new();
    for finding in findings::load_all(project)? {
        let (Some(key), Some(ruling)) = (finding.source.strip_prefix("eval:"), &finding.ruling) else { continue };
        if ruling.binding.as_ref().is_some_and(|source|source!=&finding.source){continue}
        if let Some(saved)=&ruling.scope{if scope(project,key)?!=*saved{continue}}
        let Some(class) = Class::parse(&ruling.decision) else { continue };
        // 已经修好的发现不再为以后的失败开脱。
        if finding.status == Status::Fixed {
            continue;
        }
        if latest.get(key).is_some_and(|known| time(&known.ruling.at) > time(&ruling.at)) {
            continue;
        }
        latest.insert(key.to_string(), Waiver { finding: finding.id.clone(), class, ruling: ruling.clone(), seen: None });
    }
    let issues = crate::rulings::load(project)
        .into_iter()
        .filter(|(id, ruling)| {
            matches!(crate::rulings::kind(id), Some(crate::rulings::Kind::Issue)) && matches!(ruling.decision.as_str(), "keep" | "upstream")
        })
        .map(|(id, ruling)| (id.clone(), Waiver { finding: id, class: Class::ReferenceDefect, ruling, seen: None }))
        .collect();
    latest.retain(|_, waiver| matches!(waiver.class, Class::Acceptable | Class::ReferenceDefect));
    for (key, waiver) in &mut latest {
        waiver.seen=if waiver.ruling.binding.is_some(){
            waiver.ruling.extent.clone()
        }else{extent(attestations,key,&waiver.ruling)};
    }
    Ok(Waivers { checks: latest, issues })
}

impl Waivers {
    pub fn is_empty(&self) -> bool {
        self.checks.is_empty() && self.issues.is_empty()
    }

    /// 研究者有没有接受过这项检查，不论现在的程度还在不在接受的范围内。
    pub fn known(&self, result: &CheckResult) -> Option<&Waiver> {
        self.checks.get(&result.key())
    }

    /// 这项检查现在的失败是否在接受的范围内。
    pub fn covers(&self, result: &CheckResult) -> Option<&Waiver> {
        self.known(result).filter(|waiver| waiver.seen.as_ref().is_some_and(|seen| Extent::of(result).within(seen))).or_else(|| self.kept(result))
    }

    /// 移植版与参考软件错得完全一样，并且这项检验写明的问题研究者都决定保持原样。
    /// 移植版的值一旦不同，就不再是照原样复现，这里也不再覆盖它。
    fn kept(&self, result: &CheckResult) -> Option<&Waiver> {
        let evidence = result.science.as_ref().filter(|evidence| evidence.inherited)?;
        let all = evidence.issues.iter().map(|id| self.issues.get(id)).collect::<Option<Vec<_>>>()?;
        all.first().copied()
    }

    /// 比接受的时候更严重了。
    pub fn exceeded(&self, result: &CheckResult) -> bool {
        self.known(result).is_some_and(|waiver| waiver.seen.as_ref().is_some_and(|seen| !Extent::of(result).within(seen)))
    }

    pub fn judge(&self, outcome: &EvalOutcome) -> Judged {
        let mut judged = Judged::default();
        for result in outcome.failed() {
            match self.covers(result) {
                Some(waiver) => judged.accepted.push(Accepted { result: result.clone(), waiver: waiver.clone() }),
                None => judged.failed.push(result.clone()),
            }
        }
        judged
    }
}
