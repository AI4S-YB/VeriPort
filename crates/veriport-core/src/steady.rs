//! 参考软件自己稳不稳定。
//!
//! 内存地址、进程号、时间、随机数会让参考软件两次运行的输出就不一样。拿这样的输出做逐字节的
//! 参考结果，任何实现都过不了，而用例一封存就改不了。所以采集时把参考软件运行两次
//! （[`crate::eval::capture`]，第二次里不同的文件存在参考结果旁边的 [`AGAIN_DIR`]），
//! 封存之前在这里按用例自己的比较方式核对：两次都对不上的用例不让封存。
//!
//! 同时核对参考结果没有放在输入目录里：输入目录会整个交给被测程序。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{bail, Result};

use crate::eval::ReferenceRun;
use crate::project::Project;
use crate::{checks, compare, lock, stages};

/// 参考软件第二次运行里与第一次不同的文件，放在参考结果目录下的这个子目录。
pub const AGAIN_DIR: &str = "_again";
pub const RUN_FILE: &str = "RUN.json";

/// 一处连参考软件自己都复现不了的比较。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsteady {
    pub case: String,
    /// 参考结果文件，相对项目根目录。
    pub oracle: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct Survey {
    pub relations: crate::eval::validation::Audit,
    pub unsteady: Vec<Unsteady>,
    /// 参考软件只运行过一次的用例，没有办法核对。
    pub once: Vec<String>,
    /// 把参考结果放在自己输入目录里的用例。
    pub exposed: Vec<String>,
}

/// 参考结果文件属于哪一次采集：往上找最近的 RUN.json。返回采集目录和文件在其中的相对路径。
fn capture_of(oracle: &str) -> impl Iterator<Item = (&str, &str)> {
    oracle.char_indices().rev().filter(|(_, c)| *c == '/').map(move |(at, _)| (&oracle[..at], &oracle[at + 1..]))
}

/// 核对这次要封存的用例。已经封存的不看：它们改不了，出路是研究者裁决。
pub fn survey(project: &Project) -> Result<Survey> {
    survey_where(project, |_| true)
}

pub(crate) fn survey_where(project: &Project, selected: impl Fn(&str) -> bool) -> Result<Survey> {
    let sealed = lock::load(project)?.evidence;
    let mut survey = Survey::default();
    let mut once = BTreeSet::new();
    for case in checks::load_where(&project.root, |rel| !sealed.contains_key(rel) && selected(rel))? {
        if case.exposes_answers() {
            survey.exposed.push(case.id.clone());
        }
        let mut look = |oracle: &str, differs: &dyn Fn(&Path, &Path) -> Option<String>| {
            let found = capture_of(oracle).find(|(dir, _)| project.path(dir).join(RUN_FILE).is_file());
            let Some((dir, rel)) = found else { return };
            let run: ReferenceRun = fs::read_to_string(project.path(dir).join(RUN_FILE))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
            if run.runs < 2 {
                once.insert(case.id.clone());
                return;
            }
            if !run.varies.iter().any(|file| file == rel) {
                return;
            }
            let again = project.path(dir).join(AGAIN_DIR).join(rel);
            let detail = if again.is_file() {
                differs(&project.path(oracle), &again)
            } else {
                Some(t!("only one of the two runs wrote this file", "两次运行只有一次写出了这个文件").to_string())
            };
            if let Some(detail) = detail {
                survey.unsteady.push(Unsteady { case: case.id.clone(), oracle: oracle.to_string(), detail });
            }
        };
        for spec in &case.outputs {
            look(&spec.oracle, &|first, again| {
                let lines = |path: &Path| compare::read_lines(path).map(|lines| compare::without_prefixes(lines, &spec.ignore_prefixes));
                match (lines(first), lines(again)) {
                    (Ok(first), Ok(again)) => {
                        let result = compare::compare(spec.compare, spec.tolerance, &first, &again);
                        (!result.passed()).then(|| result.first_diff.unwrap_or_default())
                    }
                    (Err(error), _) | (_, Err(error)) => Some(format!("{error:#}")),
                }
            });
        }
        if !case.stages.is_empty() {
            look(&case.stages, &|first, again| match (stages::load(first), stages::load(again)) {
                (Ok(first), Ok(again)) => stages::first_divergence(&first, &again).map(|issue| issue.detail),
                (Err(error), _) | (_, Err(error)) => Some(format!("{error:#}")),
            });
        }
    }
    survey.once = once.into_iter().collect();
    Ok(survey)
}

/// 核对之后封存。有参考软件自己都复现不了的比较，或者参考结果会随输入交给被测程序时，什么都不封存。
pub fn seal(project: &Project) -> Result<(Vec<String>, Survey)> {
    crate::evidence::publish(project, None, true)
}

pub(crate) fn require_stable(survey: &Survey) -> Result<()> {
    survey.relations.require_valid()?;
    if !survey.exposed.is_empty() {
        bail!(
            "{}",
            tf!(
                "nothing was sealed: these cases keep reference results inside their own input directory, and the whole input directory is handed to the program under evaluation: {}\n\
                 Keep the two apart: tests/oracle/<case>/ for development cases, holdout/oracle/<case>/ for holdout cases",
                "没有封存任何文件：这些用例把参考结果放在自己的输入目录里，而输入目录会整个交给被测程序：{}\n\
                 两者要分开放：开发用例放 tests/oracle/<用例>/，留出用例放 holdout/oracle/<用例>/",
                survey.exposed.join(t!(", ", "、"))
            )
        );
    }
    if !survey.unsteady.is_empty() {
        const SHOWN: usize = 12;
        let mut list: Vec<String> =
            survey.unsteady.iter().take(SHOWN).map(|item| format!("  {} · {}\n      {}", item.case, item.oracle, item.detail)).collect();
        if survey.unsteady.len() > SHOWN {
            list.push(tf!("  and {} more", "  还有 {} 处", survey.unsteady.len() - SHOWN));
        }
        bail!(
            "{}",
            tf!(
                "nothing was sealed: the reference software does not reproduce these outputs itself, so no implementation can pass the comparison\n{}\n\
                 Compare something that is the same in every run: list the varying lines under ignore_prefixes, use sorted when only the order varies, \
                 or have the case's command derive a file that keeps the relation and drops the varying value (for example addresses numbered in order of first appearance), \
                 capture again into a new directory and compare that file. If the varying output itself is in question, leave it out of the case and raise it in decisions/queue.md",
                "没有封存任何文件：下面这些输出参考软件自己两次运行就不一样，任何实现都过不了\n{}\n\
                 改成比较每次运行都相同的内容：把变化的行写进 ignore_prefixes；只是顺序变化时用 sorted；\
                 或者让用例的命令另外生成一个文件，保留关系、去掉变化的值（例如把地址按首次出现的顺序编号），重新采集到新目录后比较那个文件。\
                 如果争议就在变化的输出本身，把它从用例里去掉，写进 decisions/queue.md",
                list.join("\n")
            )
        );
    }
    Ok(())
}
