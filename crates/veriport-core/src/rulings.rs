//! 研究者的决定。
//!
//! 五类事情只能由研究者决定：参考软件自身的问题是保持还是改正（R 编号）、会改变结果的建议是否采纳
//! （A 编号）、一条差异算不算“可接受”或“参考实现的缺陷”（F 编号）、待裁决队列里的事项选哪个（Q 编号）、
//! 画像判断不建议重写时是否仍然继续（W）。
//! 决定不写在这些记录自己的文件里（那些文件 Agent 要编辑），而是由 `veriport decide` 追加到
//! `decisions/rulings.json`。这个文件任何角色都不能用编辑工具写，命令里也不能提到它，
//! `veriport decide` 不允许 Agent 运行。记录文件里的 `decided_by` 只是说明，报告不认。

use std::collections::BTreeMap;
use std::fs;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::project::Project;

pub const RULINGS: &str = "decisions/rulings.json";
pub const QUEUE: &str = "decisions/queue.md";
pub(crate) const ROUTES: &str = "decisions/question-routes.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Ruling {
    /// 问题（R0001）、建议（A0001）、发现（F0001）或待裁决事项（Q1、QM3-1）的编号。
    pub id: String,
    /// 问题：keep | fix | upstream。建议：accept | decline。发现：acceptable | reference-defect | bug。
    /// 待裁决事项：研究者选的选项，原样记下。
    pub decision: String,
    pub by: String,
    pub at: String,
    pub note: String,
    /// Newly recorded decisions also bind the exact question or evaluation
    /// source. A review cannot be repointed to waive a later failure.
    #[serde(skip_serializing_if="Option::is_none")]
    pub binding:Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]
    pub scope:Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]
    pub extent:Option<crate::accepted::Extent>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    rulings: Vec<Ruling>,
}

fn read(project: &Project) -> Result<File> {
    let path = project.path(RULINGS);
    if !path.is_file() {
        return Ok(File::default());
    }
    let text = fs::read_to_string(&path).with_context(|| tf!("cannot read {RULINGS}", "无法读取 {RULINGS}"))?;
    serde_json::from_str(&text).with_context(|| tf!("{RULINGS} cannot be parsed", "{RULINGS} 无法解析"))
}

/// 每个编号最新的一条决定。没有研究者名字的不算。
pub fn load(project: &Project) -> BTreeMap<String, Ruling> {
    let mut latest = BTreeMap::new();
    for ruling in read(project).map(|file| file.rulings).unwrap_or_default() {
        if !matches!(ruling.by.trim(), "" | "auto") {
            latest.insert(ruling.id.clone(), ruling);
        }
    }
    let rows=rows(project);
    latest.retain(|id,ruling|{
        if kind(id)!=Some(Kind::Question){return true}
        let mut matches=rows.iter().filter(|(key,_)|key==id);
        let first=matches.next();
        matches.next().is_none() && ruling.binding.as_ref().is_none_or(|hash|
            first.is_some_and(|(_,line)|crate::lock::hash_bytes(line.as_bytes())==*hash))
    });
    latest
}

/// 编号属于哪一类记录。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 参考软件自身的问题，R 开头。
    Issue,
    /// 复现之后的建议，A 开头。
    Advice,
    /// 发现记录，F 开头。
    Finding,
    /// 待裁决队列里的事项，Q 开头：`Q1`，或者在里程碑分支里提的 `QM3-1`。
    Question,
    /// 值不值得重写这道关口，编号固定为 W。
    Worth,
}

pub fn kind(id: &str) -> Option<Kind> {
    if id == crate::worth::RULING_ID {
        return Some(Kind::Worth);
    }
    let mut chars = id.chars();
    let kind = match chars.next()? {
        'R' => Kind::Issue,
        'A' => Kind::Advice,
        'F' => Kind::Finding,
        'Q' => Kind::Question,
        _ => return None,
    };
    let rest = chars.as_str();
    let number = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    // 里程碑分支里提的事项带里程碑的编号，免得两个分支重号。
    let in_milestone = || rest.rsplit_once('-').is_some_and(|(milestone, last)| !milestone.is_empty() && milestone.chars().all(in_id) && number(last));
    (number(rest) || (kind == Kind::Question && in_milestone())).then_some(kind)
}

/// 待裁决事项的编号里可以有的字符：里程碑编号不限于字母加数字。
fn in_id(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')
}

/// 队列表格第一格开头的待裁决事项编号；编号后面可以跟别的字。
pub(crate) fn question_id(cell: &str) -> Option<&str> {
    let cell = cell.trim_start();
    let whole = cell.split(|c| !in_id(c)).next()?.trim_end_matches(['-', '_', '.']);
    let plain = cell.split(|c: char| !c.is_ascii_alphanumeric()).next()?;
    [whole, plain].into_iter().find(|id| kind(id) == Some(Kind::Question))
}

/// 这个编号可以做哪些决定。待裁决事项的选项各不相同，返回空表，表示原样记下研究者写的内容。
pub fn choices(id: &str) -> &'static [&'static str] {
    match kind(id) {
        Some(Kind::Issue) => &["keep", "fix", "upstream"],
        Some(Kind::Advice) => &["accept", "decline"],
        Some(Kind::Finding) => &["acceptable", "reference-defect", "bug"],
        Some(Kind::Worth) => &["proceed", "stop"],
        Some(Kind::Question) | None => &[],
    }
}

/// `decisions/queue.md` 里的待裁决事项编号（表格里第一格以 `Q1` 或 `QM3-1` 这种编号开头的行）。
pub fn rows(project:&Project)->Vec<(String,String)>{
    let text=fs::read_to_string(project.path(QUEUE)).unwrap_or_default();
    text.lines().filter_map(|line|Some((question_id(line.trim_start().strip_prefix('|')?)?.to_owned(),line.to_owned()))).collect()
}

pub fn questions(project:&Project)->Vec<String>{
    rows(project).into_iter().map(|(id,_)|id).collect()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkKind {
    Engineering,
    Evaluation,
}

#[derive(Serialize, Deserialize)]
struct Route {
    kind: WorkKind,
    row_hash: String,
}

fn routes(project: &Project) -> Result<BTreeMap<String, Route>> {
    let path = crate::storage::check_path(&project.root, ROUTES)?;
    match fs::read(&path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.into()),
    }
}

/// Keep the original rows and IDs forever. If a row changes or a duplicate is
/// added, surface it again. A routing note can never serve as a ruling.
pub fn decision_rows(project: &Project) -> Vec<(String, String)> {
    let mut rows = rows(project);
    let Ok(routes) = routes(project) else { return rows };
    if routes.is_empty() { return rows; }
    let decided = load(project);
    let mut counts = BTreeMap::new();
    for (id, _) in &rows {
        *counts.entry(id.clone()).or_insert(0) += 1;
    }
    rows.retain(|(id, line)| counts[id] != 1 || decided.contains_key(id)
        || routes.get(id).is_none_or(|r| r.row_hash != crate::lock::hash_bytes(line.as_bytes())));
    rows
}

/// Reclassify an old handoff without editing the queue or answering it.
pub fn route_question(project: &Project, id: &str, kind: Option<WorkKind>) -> Result<()> {
    let _writer = project.exclusive("decisions")?;
    let rows = rows(project);
    let mut matching = rows.iter().filter(|(known, _)| known == id);
    let (_, line) = matching.next().filter(|_| matching.next().is_none())
        .with_context(|| format!("missing or duplicate question {id}"))?;
    let mut routes = routes(project)?;
    let (key, title) = if let Some(kind) = kind {
        anyhow::ensure!(!read(project)?.rulings.iter().any(|r| r.id == id), "{id} already has a ruling");
        anyhow::ensure!(!crate::effort::all(project).values().any(|effort| effort.halted == id),
            "{id} controls a blocked implementation");
        routes.insert(id.to_owned(), Route { kind, row_hash: crate::lock::hash_bytes(line.as_bytes()) });
        match kind {
            WorkKind::Engineering => ("engineering", t!("Engineering follow-up", "工程排查")),
            WorkKind::Evaluation => ("evaluation", t!("Before independent submission", "独立评估前准备")),
        }
    } else {
        routes.remove(id);
        ("question", t!("Returned to decisions", "放回待裁决事项"))
    };
    crate::storage::atomic(&crate::storage::check_path(&project.root, ROUTES)?, &serde_json::to_vec_pretty(&routes)?)?;
    crate::events::record(project, key, format!("{id} · {title}"), line);
    Ok(())
}

pub fn duplicates(project:&Project)->BTreeMap<String,Vec<String>>{
    let mut groups:BTreeMap<String,Vec<String>>=BTreeMap::new();
    for (id,text) in rows(project){groups.entry(id).or_default().push(text);}
    groups.retain(|_,lines|lines.len()>1);
    groups
}

/// Assign the ID and publish the complete table in the same critical section.
pub fn ask(project:&Project,milestone:Option<&str>,question:&str,options:&str,related:&str)->Result<String>{
    let _writer=project.exclusive("decisions")?;
    let path=crate::storage::check_path(&project.root,QUEUE)?;
    let text=match fs::read_to_string(&path){
        Ok(text)=>text,
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>"| ID | Question | Options | Related | Date |\n|---|---|---|---|---|\n".into(),
        Err(e)=>return Err(e.into()),
    };
    anyhow::ensure!(!question.trim().is_empty(),"missing question");
    let prefix=if let Some(id)=milestone{
        anyhow::ensure!(id.chars().all(in_id) && project.milestones()?.iter().any(|m|m.id==id),"invalid milestone {id}");
        format!("Q{id}-")
    }else{"Q".into()};
    let mut known=questions(project);
    known.extend(read(project)?.rulings.into_iter().map(|r|r.id));
    let last=known.iter().filter_map(|id|id.strip_prefix(&prefix)?.parse::<u64>().ok()).max().unwrap_or(0);
    let id=format!("{prefix}{}",last.checked_add(1).context("question ID exhausted")?);
    let clean=|s:&str|s.trim().replace(['\r','\n']," ").replace('|',"\\|");
    let row=format!("| {id} | {} | {} | {} | {} |",clean(question),clean(options),clean(related),chrono::Local::now().format("%Y-%m-%d %H:%M"));
    let mut lines=text.lines().collect::<Vec<_>>();
    let at=lines.iter().rposition(|line|line.trim_start().starts_with('|')).map_or(lines.len(),|i|i+1);
    lines.insert(at,&row);
    crate::storage::atomic(&path,(lines.join("\n")+"\n").as_bytes())?;
    Ok(id)
}

/// 记下一条决定。编号是否存在由调用方检查。
pub fn decide(project: &Project, id: &str, decision: &str, by: &str, note: &str) -> Result<Ruling> {
    decide_reviewed(project,id,decision,by,note,None)
}

pub(crate) fn decide_reviewed(project:&Project,id:&str,decision:&str,by:&str,note:&str,revision:Option<&str>)->Result<Ruling>{
    let _writer=project.exclusive("decisions")?;
    if let Some(seen)=revision {
        let items=crate::decide::items(project)?;
        let mut matching=items.iter().filter(|item|item.id==id);
        anyhow::ensure!(matching.next().is_some_and(|item|item.revision()==seen) && matching.next().is_none(),
            "{}",t!("The item changed or is ambiguous. Review it before deciding.","待决定事项已变更或编号重复，请重新核对。"));
    }
    if matches!(by.trim(), "" | "auto") {
        bail!("{}", t!("a decision needs the researcher's own name (--by)", "决定需要研究者本人的姓名（--by）"));
    }
    let Some(kind) = kind(id) else {
        bail!(
            "{}",
            tf!(
                "{id} is not the ID of an issue (R), a piece of advice (A), a finding (F) or an item pending decision (Q), nor the gate on whether the rewrite is worth doing (W)",
                "{id} 不是问题（R）、建议（A）、发现（F）、待裁决事项（Q）的编号，也不是重写价值这道关口（W）"
            )
        );
    };
    let decision = decision.trim();
    let allowed = choices(id);
    if kind == Kind::Question {
        anyhow::ensure!(decision_rows(project).iter().filter(|(known, _)| known == id).count() == 1,
            "missing, reclassified or duplicate question {id}, inspect every matching row in {QUEUE} before deciding");
        if decision.is_empty() {
            bail!(
                "{}",
                tf!("the decision for {id} cannot be empty: write down which option was chosen", "{id} 的决定不能为空：写下选的是哪个选项")
            );
        }
    } else if !allowed.contains(&decision) {
        bail!("{}", tf!("the decision for {id} must be one of: {}", "{id} 的决定只能是：{}", allowed.join(" | ")));
    }
    let mut file = read(project)?;
    let mut ruling = Ruling {
        id: id.to_string(),
        decision: decision.to_string(),
        by: by.trim().to_string(),
        at: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        note: note.to_string(),
        ..Default::default()
    };
    if kind==Kind::Question{
        ruling.binding=rows(project).into_iter().find(|(key,_)|key==id).map(|(_,line)|crate::lock::hash_bytes(line.as_bytes()));
    }else if kind==Kind::Finding{
        if let Some(finding)=crate::findings::load_all(project)?.into_iter().find(|f|f.id==id){
            ruling.binding=Some(finding.source.clone());
            if let Some(key)=finding.source.strip_prefix("eval:"){
                ruling.scope=Some(crate::accepted::scope(project,key)?);
                ruling.extent=crate::accepted::extent(&crate::attest::load_all(project)?.0,key,&ruling);
            }
        }
    }
    file.rulings.push(ruling.clone());
    let path = project.path(RULINGS);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    crate::storage::atomic(&path,(serde_json::to_string_pretty(&file)? + "\n").as_bytes())?;
    Ok(ruling)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_numbered_alone_or_within_its_milestone() {
        for id in ["Q1", "Q12", "QM3-1", "QM10-12", "QM2a-1", "Qread-input-3", "QM1.2-1"] {
            assert_eq!(kind(id), Some(Kind::Question), "{id}");
        }
        // 里程碑的写法只用于待裁决事项。
        for id in ["", "Q", "Q-1", "QM3", "QM3-", "QM3-a", "QM3 -1", "QM/3-1", "RM3-1", "AM3-1", "FM3-1", "W-1", "M3-1"] {
            assert_eq!(kind(id), None, "{id}");
        }
        assert_eq!((kind("R0001"), kind("F0001")), (Some(Kind::Issue), Some(Kind::Finding)));
    }

    #[test]
    fn a_question_id_ends_where_the_text_begins() {
        for (cell, id) in [
            (" Q1 ", "Q1"),
            (" Q1. Which genome", "Q1"),
            (" Q1-Q3 ", "Q1"),
            (" Q1（M3）", "Q1"),
            (" QM3-1 ", "QM3-1"),
            (" QM3-1. Which genome", "QM3-1"),
            (" QM3-1：分母", "QM3-1"),
        ] {
            assert_eq!(question_id(cell), Some(id), "{cell}");
        }
        for cell in ["", "---", " ID ", " 编号 ", " QM3 ", " F0001 "] {
            assert_eq!(question_id(cell), None, "{cell}");
        }
    }
}
