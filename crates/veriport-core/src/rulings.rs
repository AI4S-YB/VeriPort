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
pub fn questions(project: &Project) -> Vec<String> {
    let text = fs::read_to_string(project.path(QUEUE)).unwrap_or_default();
    let mut ids = Vec::new();
    for line in text.lines() {
        let Some(cell) = line.trim_start().strip_prefix('|') else { continue };
        let Some(id) = question_id(cell) else { continue };
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_string());
        }
    }
    ids
}

/// 记下一条决定。编号是否存在由调用方检查。
pub fn decide(project: &Project, id: &str, decision: &str, by: &str, note: &str) -> Result<Ruling> {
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
    let ruling = Ruling {
        id: id.to_string(),
        decision: decision.to_string(),
        by: by.trim().to_string(),
        at: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        note: note.to_string(),
    };
    file.rulings.push(ruling.clone());
    let path = project.path(RULINGS);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, serde_json::to_string_pretty(&file)? + "\n")?;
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
