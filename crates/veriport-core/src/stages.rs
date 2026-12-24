//! 阶段计数的读取与核对。文件格式由 `veriport-trace` 写出，参考软件一侧的计数用同样的格式保存。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StageCount {
    pub name: String,
    pub input: u64,
    pub output: u64,
    /// 一条输入产生多条输出的阶段，不参与守恒检查。
    pub expanding: bool,
    pub dropped: BTreeMap<String, u64>,
    /// 这个阶段的用时。多线程时各线程相加。老版本的计数库不写这一项。
    pub seconds: f64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StageFile {
    stages: Vec<StageCount>,
}

pub fn load(path: &Path) -> Result<Vec<StageCount>> {
    let text = fs::read_to_string(path).with_context(|| tf!("Cannot read stage counts {}", "无法读取阶段计数 {}", path.display()))?;
    let file: StageFile =
        serde_json::from_str(&text).with_context(|| tf!("Stage counts {} are malformed", "阶段计数 {} 格式错误", path.display()))?;
    Ok(file.stages)
}

/// 一处阶段计数问题：发生在哪个阶段，具体是什么。
#[derive(Debug, Clone, PartialEq)]
pub struct StageIssue {
    pub stage: String,
    pub detail: String,
}

/// 守恒检查：每个阶段 `input == output + 丢弃之和`，相邻阶段上一级的 `output` 等于下一级的 `input`。
/// 返回第一处不守恒的位置。
pub fn conservation(stages: &[StageCount]) -> Option<StageIssue> {
    for (index, stage) in stages.iter().enumerate() {
        if !stage.expanding {
            let dropped: u64 = stage.dropped.values().sum();
            if stage.input != stage.output + dropped {
                return Some(StageIssue {
                    stage: stage.name.clone(),
                    detail: tf!(
                        "{} records in, {} out, {} dropped, {} unaccounted for",
                        "进入 {} 条，输出 {} 条，丢弃 {} 条，有 {} 条去向不明",
                        stage.input,
                        stage.output,
                        dropped,
                        stage.input.abs_diff(stage.output + dropped)
                    ),
                });
            }
        }
        if let Some(next) = stages.get(index + 1) {
            if stage.output != next.input {
                return Some(StageIssue {
                    stage: next.name.clone(),
                    detail: tf!(
                        "The previous stage {} output {} records, this stage received only {}",
                        "上一阶段 {} 输出 {} 条，这一阶段只收到 {} 条",
                        stage.name, stage.output, next.input
                    ),
                });
            }
        }
    }
    None
}

/// 与参考软件的阶段计数逐级比较，返回第一个出现分歧的阶段。
/// 这是定位“问题出在哪一层”的依据：分歧之前的阶段可以排除。
pub fn first_divergence(expected: &[StageCount], actual: &[StageCount]) -> Option<StageIssue> {
    for want in expected {
        let Some(got) = actual.iter().find(|stage| stage.name == want.name) else {
            return Some(StageIssue {
                stage: want.name.clone(),
                detail: t!("The implementation did not report counts for this stage", "实现没有报告这个阶段的计数").to_string(),
            });
        };
        if got.input != want.input {
            return Some(StageIssue {
                stage: want.name.clone(),
                detail: tf!("Records in: reference {}, implementation {}", "进入的记录数：参考 {}，实现 {}", want.input, got.input),
            });
        }
        let nonzero = |counts: &BTreeMap<String, u64>| -> BTreeMap<String, u64> {
            counts.iter().filter(|(_, n)| **n > 0).map(|(k, n)| (k.clone(), *n)).collect()
        };
        if nonzero(&got.dropped) != nonzero(&want.dropped) {
            let reasons: Vec<String> = want
                .dropped
                .keys()
                .chain(got.dropped.keys())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .filter(|reason| {
                    want.dropped.get(*reason).copied().unwrap_or(0) != got.dropped.get(*reason).copied().unwrap_or(0)
                })
                .map(|reason| {
                    tf!(
                        "{reason}: reference {}, implementation {}",
                        "{reason}：参考 {}，实现 {}",
                        want.dropped.get(reason).copied().unwrap_or(0),
                        got.dropped.get(reason).copied().unwrap_or(0)
                    )
                })
                .collect();
            return Some(StageIssue {
                stage: want.name.clone(),
                detail: tf!("Dropped record counts differ ({})", "丢弃的记录数不同（{}）", reasons.join(t!("; ", "；"))),
            });
        }
        if got.output != want.output {
            return Some(StageIssue {
                stage: want.name.clone(),
                detail: tf!("Records out: reference {}, implementation {}", "输出的记录数：参考 {}，实现 {}", want.output, got.output),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(name: &str, input: u64, output: u64, dropped: &[(&str, u64)]) -> StageCount {
        StageCount {
            name: name.to_string(),
            input,
            output,
            expanding: false,
            dropped: dropped.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            seconds: 0.0,
        }
    }

    #[test]
    fn conservation_finds_unaccounted_records() {
        let ok = [stage("read", 100, 100, &[]), stage("filter", 100, 90, &[("short", 10)])];
        assert_eq!(conservation(&ok), None);

        let lost = [stage("read", 100, 100, &[]), stage("filter", 100, 90, &[("short", 7)])];
        assert_eq!(conservation(&lost).unwrap().stage, "filter");

        let gap = [stage("read", 100, 100, &[]), stage("filter", 40, 40, &[])];
        assert_eq!(conservation(&gap).unwrap().stage, "filter");
    }

    #[test]
    fn divergence_points_at_the_earliest_stage() {
        crate::lang::set_for_thread(crate::lang::Lang::Zh);
        let reference = [stage("read", 100, 100, &[]), stage("filter", 100, 90, &[("short", 10)])];
        // 少读了数据：后面每个阶段都会不同，但应当指向最早的 read。
        let truncated = [stage("read", 34, 34, &[]), stage("filter", 34, 30, &[("short", 4)])];
        assert_eq!(first_divergence(&reference, &truncated).unwrap().stage, "read");

        let wrong_filter = [stage("read", 100, 100, &[]), stage("filter", 100, 95, &[("short", 5)])];
        let issue = first_divergence(&reference, &wrong_filter).unwrap();
        assert_eq!(issue.stage, "filter");
        assert!(issue.detail.contains("short：参考 10，实现 5"));

        assert_eq!(first_divergence(&reference, &reference), None);
        // 丢弃数为 0 的原因，写出来和不写是一回事。
        let explicit_zero = [stage("read", 100, 100, &[("bad", 0)]), stage("filter", 100, 90, &[("short", 10)])];
        assert_eq!(first_divergence(&explicit_zero, &reference), None);
    }
}
