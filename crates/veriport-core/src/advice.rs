//! 建议：复现完成之后，哪里还可以做得更好。
//!
//! 发现记录说的是“实现与参考软件哪里不一样”；建议说的是“与参考软件一样之后，下一步值得做什么”：
//! 能让它更快的做法、参考软件自身值得修正的行为、范围之外值得补上的功能。
//! 每条建议是 `decisions/advice/` 下的一个 Markdown 文件。最要紧的一栏是 `changes_results`：
//! 不改变结果的建议可以直接安排；会改变结果的建议意味着不再与参考软件一致，只能由研究者决定。

use std::fs;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::loose;
use crate::project::Project;
use crate::rulings::{self, Ruling};

pub const ADVICE_DIR: &str = "decisions/advice";

pub const KINDS: [&str; 5] = ["performance", "correctness", "scope", "usability", "maintenance"];

/// 类别的称呼；不认识的类别没有。
pub fn kind_name(key: &str) -> Option<&'static str> {
    Some(match key {
        "performance" => t!("performance", "性能"),
        "correctness" => t!("correctness", "正确性"),
        "scope" => t!("scope", "范围"),
        "usability" => t!("usability", "易用性"),
        "maintenance" => t!("maintenance", "维护"),
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effect {
    /// 不改变结果：输出仍与参考软件一致。
    Preserves,
    /// 会改变结果：需要研究者决定。
    Changes,
    /// 提出的人没有说明，按“可能改变结果”对待。
    Unknown,
}

impl Effect {
    pub fn parse(text: &str) -> Effect {
        match text.trim() {
            "no" | "false" => Effect::Preserves,
            "yes" | "true" => Effect::Changes,
            _ => Effect::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Effect::Preserves => t!("does not change results", "不改变结果"),
            Effect::Changes => t!("changes results, needs the researcher's decision", "会改变结果，需要研究者决定"),
            Effect::Unknown => t!("effect on results not stated, treated as changing them", "没有说明是否改变结果，按会改变对待"),
        }
    }
}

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
    changes_results: String,
    #[serde(deserialize_with = "loose::string")]
    status: String,
    #[serde(deserialize_with = "loose::string")]
    basis: String,
    #[serde(deserialize_with = "loose::string")]
    gain: String,
    #[serde(deserialize_with = "loose::string")]
    cost: String,
    #[serde(deserialize_with = "loose::string")]
    by: String,
    #[serde(deserialize_with = "loose::string")]
    decided_by: String,
}

#[derive(Debug, Clone)]
pub struct Advice {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub effect: Effect,
    /// proposed | accepted | declined | done
    pub status: String,
    /// 依据：基准记录、发现记录、论文或已有实现的出处。
    pub basis: String,
    pub gain: String,
    pub cost: String,
    pub by: String,
    pub decided_by: String,
    pub path: PathBuf,
    pub problems: Vec<String>,
}

impl Advice {
    pub fn kind_label(&self) -> &str {
        kind_name(&self.kind).unwrap_or(self.kind.as_str())
    }

    pub fn status_label(&self) -> &'static str {
        match self.status.as_str() {
            "accepted" => t!("accepted", "已采纳"),
            "declined" => t!("declined", "不采纳"),
            "done" => t!("done", "已完成"),
            _ => t!("pending decision", "待决定"),
        }
    }

    pub fn open(&self) -> bool {
        !matches!(self.status.as_str(), "declined" | "done")
    }
}

fn parse(path: PathBuf, text: &str, ruling: Option<&Ruling>) -> Advice {
    let mut problems = Vec::new();
    let front = text.strip_prefix("---").and_then(|rest| rest.find("\n---").map(|end| &rest[..end]));
    let front: Front = match front.map(serde_yaml_ng::from_str::<Front>) {
        Some(Ok(front)) => front,
        Some(Err(error)) => {
            problems.push(tf!("front matter cannot be parsed: {error}", "文件头无法解析：{error}"));
            Front::default()
        }
        None => {
            problems.push(t!("front matter missing", "缺少文件头").to_string());
            Front::default()
        }
    };
    if front.basis.is_empty() {
        problems.push(
            t!(
                "no basis given (basis): advice must point to a benchmark record, a finding or a source",
                "没有写依据（basis）：建议要指向基准记录、发现记录或出处"
            )
            .to_string(),
        );
    }
    let effect = Effect::parse(&front.changes_results);
    // 采纳一条会改变结果的建议，等于同意不再与参考软件一致：只认研究者用 `veriport decide` 记下的决定。
    let mut status = if front.status.is_empty() { "proposed".to_string() } else { front.status };
    let mut decided_by = String::new();
    match ruling {
        Some(ruling) if ruling.decision == "decline" => {
            status = "declined".to_string();
            decided_by = ruling.by.clone();
        }
        Some(ruling) => {
            if status != "done" {
                status = "accepted".to_string();
            }
            decided_by = ruling.by.clone();
        }
        None if effect != Effect::Preserves && matches!(status.as_str(), "accepted" | "done") => {
            problems.push(
                t!(
                    "advice that changes results is marked accepted in the file, which does not count: acceptance is recorded by the researcher running veriport decide; still counted as pending decision",
                    "会改变结果的建议在文件里标成了已采纳，这不算数：采纳由研究者运行 veriport decide 记录，仍按待决定计"
                )
                .to_string(),
            );
            status = "proposed".to_string();
        }
        None => {}
    }
    let fallback = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    Advice {
        id: if front.id.is_empty() { fallback } else { front.id },
        title: front.title,
        kind: if front.kind.is_empty() { "performance".to_string() } else { front.kind },
        effect,
        status,
        basis: front.basis,
        gain: front.gain,
        cost: front.cost,
        by: front.by,
        decided_by,
        path,
        problems,
    }
}

/// 读取全部建议，按编号排序。
pub fn load_all(project: &Project) -> Result<Vec<Advice>> {
    let dir = project.path(ADVICE_DIR);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .with_context(|| tf!("cannot read {ADVICE_DIR}", "无法读取 {ADVICE_DIR}"))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            path.is_file() && name.ends_with(".md") && name.starts_with('A')
        })
        .collect();
    files.sort();
    let rulings = rulings::load(project);
    let mut all = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path).with_context(|| tf!("cannot read {}", "无法读取 {}", path.display()))?;
        let id = parse(path.clone(), &text, None).id;
        all.push(parse(path, &text, rulings.get(&id)));
    }
    Ok(all)
}

pub struct New<'a> {
    pub title: &'a str,
    pub kind: &'a str,
    /// yes | no | unknown
    pub changes_results: &'a str,
    pub basis: &'a str,
    pub gain: &'a str,
    pub cost: &'a str,
    pub by: &'a str,
}

fn yaml_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " "))
}

/// 新建一条建议，返回文件路径。正文由提出建议的角色接着填写。
pub fn create(project: &Project, new: &New) -> Result<PathBuf> {
    if !KINDS.contains(&new.kind) {
        bail!("{}", tf!("unknown kind {}, choose from: {}", "未知的类别 {}，可选：{}", new.kind, KINDS.join(" | ")));
    }
    if !matches!(new.changes_results, "yes" | "no" | "unknown") {
        bail!("{}", t!("--changes-results must be yes, no or unknown", "--changes-results 只能是 yes、no 或 unknown"));
    }
    let dir = project.path(ADVICE_DIR);
    fs::create_dir_all(&dir)?;
    let _alone = project.exclusive("records")?;
    let next = load_all(project)?
        .iter()
        .filter_map(|advice| advice.id.trim_start_matches('A').parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("A{next:04}");
    let path = dir.join(format!("{id}.md"));
    let text = tf!(
        "---\nid: {id}\ntitle: {}\n# performance | correctness | scope | usability | maintenance\nkind: {}\n# Whether the output under default usage changes once this advice is carried out: no (unchanged, still matches the reference software) | yes (changes) | unknown\nchanges_results: {}\n# proposed | done. Set it to done once advice that does not change results has been carried out. Accepting or declining is the researcher's decision: veriport decide {id} --decision accept|decline --by <name>\nstatus: proposed\n# Basis: a benchmark record, a finding, a paper, or the source of an existing implementation\nbasis: {}\n# Expected gain, with numbers and their source where possible\ngain: {}\n# Cost: effort, risk, which kernels have to change\ncost: {}\nby: {}\n---\n\n## Current state\n\n(what it is like now, and which benchmark record or finding the numbers come from)\n\n## Advice\n\n(what exactly to do)\n\n## Basis\n\n(why it should work: evidence you measured yourself, or what another implementation got by doing this, with the source)\n\n## Effect on results\n\n(whether the output changes; if it does, which records and fields, by how much, and how to verify that the change is acceptable)\n",
        "---\nid: {id}\ntitle: {}\n# performance | correctness | scope | usability | maintenance\nkind: {}\n# 这条建议做了之后，默认用法下的输出会不会变：no（不变，仍与参考软件一致）| yes（会变）| unknown\nchanges_results: {}\n# proposed | done。不改变结果的建议做完后改成 done。采纳或不采纳由研究者决定：veriport decide {id} --decision accept|decline --by 姓名\nstatus: proposed\n# 依据：基准记录、发现记录、论文或已有实现的出处\nbasis: {}\n# 预期的收益，尽量给数字和出处\ngain: {}\n# 代价：工作量、风险、要动哪些内核\ncost: {}\nby: {}\n---\n\n## 现状\n\n（现在是什么样，数字来自哪条基准记录或哪条发现）\n\n## 建议\n\n（具体做什么）\n\n## 依据\n\n（为什么认为有效：自己测到的证据，或者别的实现这样做的结果及出处）\n\n## 对结果的影响\n\n（输出会不会变；会变的话，哪些记录、哪些字段、变化有多大，怎么验证变化是可以接受的）\n",
        yaml_string(new.title),
        new.kind,
        new.changes_results,
        yaml_string(new.basis),
        yaml_string(new.gain),
        yaml_string(new.cost),
        yaml_string(new.by),
    );
    fs::write(&path, text)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepting_a_result_changing_advice_needs_a_person() {
        let text = "---\nid: A0001\ntitle: \"换种子算法\"\nkind: performance\nchanges_results: yes\nstatus: accepted\nbasis: \"论文\"\n---\n";
        let advice = parse(PathBuf::from("A0001.md"), text, None);
        assert_eq!(advice.effect, Effect::Changes);
        assert_eq!(advice.status, "proposed");
        assert_eq!(advice.problems.len(), 1);

        // 在文件里写上名字也不算数；只认 veriport decide 记下的决定。
        let signed = text.replace("status: accepted", "status: accepted\ndecided_by: \"Xu\"");
        assert_eq!(parse(PathBuf::from("A0001.md"), &signed, None).status, "proposed");
        let ruling = Ruling { id: "A0001".into(), decision: "accept".into(), by: "Xu".into(), ..Default::default() };
        let proposed = text.replace("status: accepted", "status: proposed");
        let advice = parse(PathBuf::from("A0001.md"), &proposed, Some(&ruling));
        assert_eq!((advice.status.as_str(), advice.decided_by.as_str(), advice.problems.len()), ("accepted", "Xu", 0));
        let declined = Ruling { decision: "decline".into(), ..ruling };
        assert_eq!(parse(PathBuf::from("A0001.md"), text, Some(&declined)).status, "declined");

        let safe = text.replace("changes_results: yes", "changes_results: no");
        let advice = parse(PathBuf::from("A0001.md"), &safe, None);
        assert_eq!((advice.effect, advice.status.as_str()), (Effect::Preserves, "accepted"));
    }
}
