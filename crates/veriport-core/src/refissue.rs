//! 参考软件自身的问题。
//!
//! VeriPort 做的是把参考软件原样搬过来：结果与它逐字节一致。参考软件里疑似的 bug、写死的假设、
//! 与自己文档不符的行为，也因此被原样搬了过来。这些不是移植的错误，发现记录里没有它们的位置；
//! 但研究者必须知道它们存在，并决定下一步是保持一致还是改正。
//! 每个问题是 `decisions/reference/` 下的一个 Markdown 文件，写明现象、证据和影响。
//! 决定只能由研究者做，用 `veriport decide` 记在 `decisions/rulings.json`；写在这些文件里的决定不算数。

use std::fs;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::loose;
use crate::project::Project;
use crate::rulings::{self, Ruling};

pub const ISSUES_DIR: &str = "decisions/reference";

pub const KINDS: [(&str, &str); 5] = [
    ("bug", "疑似 bug"),
    ("assumption", "写死的假设"),
    ("inconsistency", "与文档或论文不符"),
    ("fragile", "依赖运行环境"),
    ("other", "其他"),
];

pub const DECISIONS: [(&str, &str); 4] = [
    ("pending", "待研究者决定"),
    ("keep", "保持与参考软件一致"),
    ("fix", "改正，偏离参考软件"),
    ("upstream", "保持一致，并报告给上游"),
];

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Front {
    #[serde(deserialize_with = "loose::string")]
    id: String,
    #[serde(deserialize_with = "loose::string")]
    title: String,
    #[serde(deserialize_with = "loose::string")]
    kind: String,
    #[serde(deserialize_with = "loose::string")]
    evidence: String,
    #[serde(deserialize_with = "loose::string")]
    impact: String,
    #[serde(deserialize_with = "loose::string")]
    affects_results: String,
    #[serde(deserialize_with = "loose::string")]
    handling: String,
    #[serde(deserialize_with = "loose::string")]
    decision: String,
    #[serde(deserialize_with = "loose::string")]
    decided_by: String,
    #[serde(deserialize_with = "loose::string")]
    related: String,
    #[serde(deserialize_with = "loose::string")]
    found_by: String,
}

#[derive(Debug, Clone)]
pub struct Issue {
    pub id: String,
    pub title: String,
    pub kind: String,
    /// 能让人亲眼看到这个问题的东西：参考软件在某份输入上的实际输出、源码位置。
    pub evidence: String,
    /// 谁、在什么情况下会受影响。
    pub impact: String,
    /// 正常使用时是否影响科学结果：yes | no | unknown。
    pub affects_results: String,
    /// 移植现在怎么处理：reproduced（照原样复现）| excluded（不在范围内）。
    pub handling: String,
    /// 采信的决定，只来自 `veriport decide`；没有就是 pending。
    pub decision: String,
    pub decided_by: String,
    pub decision_note: String,
    pub related: String,
    pub found_by: String,
    pub path: PathBuf,
    pub problems: Vec<String>,
}

fn label<'a>(table: &'a [(&'a str, &'a str)], key: &'a str) -> &'a str {
    table.iter().find(|(k, _)| *k == key).map_or(key, |(_, label)| label)
}

impl Issue {
    pub fn kind_label(&self) -> &str {
        label(&KINDS, &self.kind)
    }

    pub fn decision_label(&self) -> &str {
        label(&DECISIONS, &self.decision)
    }

    pub fn handling_label(&self) -> &'static str {
        match self.handling.as_str() {
            "excluded" => "不在移植范围内",
            _ => "照原样复现",
        }
    }

    pub fn affects_label(&self) -> &'static str {
        match self.affects_results.as_str() {
            "yes" | "true" => "是",
            "no" | "false" => "否",
            _ => "不清楚",
        }
    }

    pub fn pending(&self) -> bool {
        self.decision == "pending"
    }
}

fn parse(path: PathBuf, text: &str, ruling: Option<&Ruling>) -> Issue {
    let mut problems = Vec::new();
    let front = text.strip_prefix("---").and_then(|rest| rest.find("\n---").map(|end| &rest[..end]));
    let front: Front = match front.map(serde_yaml_ng::from_str::<Front>) {
        Some(Ok(front)) => front,
        Some(Err(error)) => {
            problems.push(format!("文件头无法解析：{error}"));
            Front::default()
        }
        None => {
            problems.push("缺少文件头".to_string());
            Front::default()
        }
    };
    if front.evidence.is_empty() {
        problems.push("没有证据（evidence）：要指向参考软件的实际输出或源码位置".to_string());
    }
    if front.impact.is_empty() {
        problems.push("没有写影响（impact）".to_string());
    }
    // 决定只能由研究者做，并且只认 `veriport decide` 记下的。
    if !matches!(front.decision.as_str(), "" | "pending") || !front.decided_by.is_empty() {
        problems.push("文件里写的决定不算数：决定由研究者运行 veriport decide 记录".to_string());
    }
    let (decision, decided_by, decision_note) = match ruling {
        Some(ruling) => (ruling.decision.clone(), ruling.by.clone(), ruling.note.clone()),
        None => ("pending".to_string(), String::new(), String::new()),
    };
    let fallback = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    Issue {
        id: if front.id.is_empty() { fallback } else { front.id },
        title: front.title,
        kind: if front.kind.is_empty() { "other".to_string() } else { front.kind },
        evidence: front.evidence,
        impact: front.impact,
        affects_results: if front.affects_results.is_empty() { "unknown".to_string() } else { front.affects_results },
        handling: if front.handling.is_empty() { "reproduced".to_string() } else { front.handling },
        decision,
        decided_by,
        decision_note,
        related: front.related,
        found_by: front.found_by,
        path,
        problems,
    }
}

/// 读取全部记录，按编号排序。
pub fn load_all(project: &Project) -> Result<Vec<Issue>> {
    let dir = project.path(ISSUES_DIR);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .with_context(|| format!("无法读取 {ISSUES_DIR}"))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            path.is_file() && name.ends_with(".md") && name.starts_with('R') && name != "README.md"
        })
        .collect();
    files.sort();
    let rulings = rulings::load(project);
    let mut all = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path).with_context(|| format!("无法读取 {}", path.display()))?;
        let mut issue = parse(path, &text, None);
        if let Some(ruling) = rulings.get(&issue.id) {
            issue.decision = ruling.decision.clone();
            issue.decided_by = ruling.by.clone();
            issue.decision_note = ruling.note.clone();
        }
        all.push(issue);
    }
    Ok(all)
}

pub struct New<'a> {
    pub title: &'a str,
    pub kind: &'a str,
    pub evidence: &'a str,
    pub impact: &'a str,
    /// yes | no | unknown
    pub affects_results: &'a str,
    /// reproduced | excluded
    pub handling: &'a str,
    pub related: &'a str,
    pub found_by: &'a str,
}

fn yaml_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " "))
}

/// 新建一条记录，返回文件路径。正文由发现问题的角色接着填写；决定一栏留给研究者。
pub fn create(project: &Project, new: &New) -> Result<PathBuf> {
    if !KINDS.iter().any(|(key, _)| *key == new.kind) {
        bail!("未知的类型 {}，可选：{}", new.kind, KINDS.map(|(key, _)| key).join(" | "));
    }
    if !matches!(new.affects_results, "yes" | "no" | "unknown") {
        bail!("--affects-results 只能是 yes、no 或 unknown");
    }
    if !matches!(new.handling, "reproduced" | "excluded") {
        bail!("--handling 只能是 reproduced 或 excluded");
    }
    if new.evidence.trim().is_empty() || new.impact.trim().is_empty() {
        bail!("证据（--evidence）和影响（--impact）都必须填写");
    }
    let dir = project.path(ISSUES_DIR);
    fs::create_dir_all(&dir)?;
    let next = load_all(project)?
        .iter()
        .filter_map(|issue| issue.id.trim_start_matches('R').parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("R{next:04}");
    let path = dir.join(format!("{id}.md"));
    let text = format!(
        "---\nid: {id}\ntitle: {}\n# bug（疑似 bug）| assumption（写死的假设）| inconsistency（与文档或论文不符）| fragile（依赖运行环境）| other\nkind: {}\n# 证据：参考软件在某份输入上的实际输出（tests/oracle/ 下的路径）、源码的文件和行号\nevidence: {}\n# 影响：谁、在什么情况下会受影响\nimpact: {}\n# 正常使用时是否影响科学结果：yes | no | unknown\naffects_results: {}\n# 移植现在怎么处理：reproduced（照原样复现）| excluded（不在移植范围内）\nhandling: {}\n# 相关的待裁决事项、发现、建议的编号\nrelated: {}\nfound_by: {}\n# 决定不写在这个文件里。研究者运行：veriport decide {id} --decision keep|fix|upstream --by 姓名\n# keep 保持与参考软件一致；fix 改正，偏离参考软件；upstream 保持一致并报告给上游\n---\n\n## 现象\n\n（参考软件实际做了什么，在什么输入上；它的文档、注释或论文说的是什么）\n\n## 证据\n\n（怎么亲眼看到：输入、命令、实际输出。尽量指向已封存的参考结果）\n\n## 影响\n\n（哪类数据、哪类用户会遇到；遇到时结果错多少；有没有可能已经影响了发表的结果）\n\n## 可以怎么办\n\n（保持一致的理由；改正的做法，以及改正之后用什么来验证，因为那时参考软件不再是参考结果的来源）\n",
        yaml_string(new.title),
        new.kind,
        yaml_string(new.evidence),
        yaml_string(new.impact),
        new.affects_results,
        new.handling,
        yaml_string(new.related),
        yaml_string(new.found_by),
    );
    fs::write(&path, text)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_written_in_the_file_does_not_count() {
        let text = "---\nid: R0001\ntitle: \"基因组大小写死\"\nkind: assumption\nevidence: \"源码第 54 行\"\nimpact: \"非 hg19 的数据\"\naffects_results: yes\ndecision: fix\ndecided_by: \"Xu\"\n---\n";
        let issue = parse(PathBuf::from("R0001.md"), text, None);
        assert!(issue.pending());
        assert_eq!(issue.problems.len(), 1);
        assert_eq!(issue.affects_label(), "是");

        let ruling = Ruling { id: "R0001".into(), decision: "fix".into(), by: "Xu".into(), ..Default::default() };
        let clean = text.replace("decision: fix\ndecided_by: \"Xu\"\n", "");
        let issue = parse(PathBuf::from("R0001.md"), &clean, Some(&ruling));
        assert_eq!((issue.decision.as_str(), issue.decided_by.as_str(), issue.problems.len()), ("fix", "Xu", 0));

        let bare = "---\nid: R0002\ntitle: \"x\"\n---\n";
        assert_eq!(parse(PathBuf::from("R0002.md"), bare, None).problems.len(), 2);
    }
}
