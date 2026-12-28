//! 验收清单的厚度。
//!
//! “满足契约”只说明实现通过了验收清单里的每一项，清单本身有多厚它不管：
//! 59 项检查全过和 414 项检查全过，结论是同一句话。这里把清单的规模数出来，
//! 放在结论旁边；契约可以给其中几项规定下限，低于下限就不算达标。
//!
//! 所有数字都由工具从已封存的清单、采信的评估和交叉检验记录里数出来，Agent 不能填写。
//! 数量不等于质量：清单可以靠重复的用例变厚。所以另外数一项“清单之外才发现的差异”，
//! 它直接说明清单漏过了多少。

use std::collections::BTreeSet;

use serde::Deserialize;

use crate::checks::Checks;
use crate::corpus;
use crate::crosscheck::{self, Probe};
use crate::eval::EvalOutcome;
use crate::findings::{Class, Finding};

/// 契约规定的下限，写在 `acceptance.thickness` 下。0 表示不设下限。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Floors {
    /// 验收用例数（不含留出）。
    pub min_cases: usize,
    /// 预期以非零状态退出的用例数：错误路径也要有人看。
    pub min_error_cases: usize,
    /// 留出用例数。
    pub min_holdout_cases: usize,
    /// 评估器实际运行的检查项数（五层合计）。
    pub min_checks: usize,
    /// 针对当前代码做过交叉检验的输入份数。
    pub min_crosscheck_inputs: usize,
}

impl Floors {
    pub fn is_empty(&self) -> bool {
        self.min_cases == 0
            && self.min_error_cases == 0
            && self.min_holdout_cases == 0
            && self.min_checks == 0
            && self.min_crosscheck_inputs == 0
    }
}

#[derive(Debug, Clone, Default)]
pub struct Thickness {
    /// 验收用例（不含留出）。
    pub cases: usize,
    /// 这些用例用到的不同输入目录数。同一份输入配不同参数算一个。
    pub inputs: usize,
    pub holdout_cases: usize,
    /// 预期以非零状态退出的用例（含留出）。
    pub error_cases: usize,
    /// 声明要比对的输出，各用例之和。
    pub outputs: usize,
    /// 逐阶段核对记录数的用例。
    pub staged_cases: usize,
    /// 声明的性质和变形关系，各用例之和。
    pub properties: usize,
    pub metamorphic: usize,
    pub science: usize,
    /// 采信的那次评估运行了多少项检查。还没有评估时为空。
    pub checks: Option<usize>,
    /// 那次评估里逐条比对的记录数（开发数据与留出数据之和）。
    pub records: Option<u64>,
    /// 交叉检验的探测数，以及它们声明要生成的输入份数。
    pub probes: usize,
    pub probe_inputs: usize,
    /// 其中从探测库导入的探测：别的移植在同一个参考软件上积累下来的输入。
    pub shared_probes: usize,
    /// 探测用到的变异种类，满分见 [`crosscheck::MUTATIONS`]。
    pub mutations: usize,
    /// 采信的那次交叉检验实际运行的输入份数，其中由参考软件裁决的份数。
    pub crosscheck_inputs: Option<usize>,
    pub reference_ran: Option<usize>,
    /// 交叉检验记录针对的是旧代码。
    pub crosscheck_stale: bool,
    /// 清单之外才发现的差异：由交叉检验发现的，和由其他来源（人工核对、别处的探测）发现的。
    pub escaped_crosscheck: usize,
    pub escaped_other: usize,
    /// 参考软件的代码行数（契约 `reference.lines`），0 表示没有填。
    pub reference_lines: u64,
}

/// 从清单、探测、采信的评估和交叉检验记录里数出厚度。
pub fn measure(
    checks: &Checks,
    probes: &[Probe],
    evaluation: Option<&EvalOutcome>,
    crosscheck: Option<&(crosscheck::Record, bool)>,
    findings: &[Finding],
    reference_lines: u64,
) -> Thickness {
    let dev: Vec<_> = checks.cases.iter().filter(|case| !case.is_holdout()).collect();
    let inputs: BTreeSet<&str> = dev.iter().map(|case| case.input.as_str()).collect();
    let mutations: BTreeSet<&str> =
        probes.iter().filter_map(|probe| probe.mutate.as_ref()).flat_map(|m| m.ops.iter().map(String::as_str)).collect();
    // 差异类的发现里，不是评估器记下的那些，就是清单没拦住的。
    let escaped = |crosschecked: bool| {
        findings
            .iter()
            .filter(|finding| !matches!(finding.declared, Class::Optimization | Class::Uncovered))
            .filter(|finding| !finding.source.is_empty() && !finding.source.starts_with("eval:"))
            .filter(|finding| finding.source.starts_with("crosscheck:") == crosschecked)
            .count()
    };
    Thickness {
        cases: dev.len(),
        inputs: inputs.len(),
        holdout_cases: checks.cases.len() - dev.len(),
        error_cases: checks.cases.iter().filter(|case| case.exit_code != 0).count(),
        outputs: checks.cases.iter().map(|case| case.outputs.len()).sum(),
        staged_cases: checks.cases.iter().filter(|case| !case.stages.is_empty()).count(),
        properties: checks.cases.iter().map(|case| case.properties.len()).sum(),
        metamorphic: checks.cases.iter().map(|case| case.metamorphic.len()).sum(),
        science: checks.cases.iter().map(|case| case.science.len()).sum(),
        checks: evaluation.map(|outcome| outcome.results.len()),
        records: evaluation.map(|outcome| outcome.metrics.dev_records + outcome.metrics.holdout_records),
        probes: probes.len(),
        probe_inputs: probes.iter().map(Probe::inputs).sum(),
        shared_probes: probes.iter().filter(|probe| probe.id.starts_with(corpus::PROBE_PREFIX)).count(),
        mutations: mutations.len(),
        crosscheck_inputs: crosscheck.map(|(record, _)| record.inputs()),
        reference_ran: crosscheck.map(|(record, _)| record.reference_ran()),
        crosscheck_stale: crosscheck.is_some_and(|(_, stale)| *stale),
        escaped_crosscheck: escaped(true),
        escaped_other: escaped(false),
        reference_lines,
    }
}

fn count(value: Option<usize>) -> String {
    value.map_or(t!("none yet", "还没有").to_string(), |value| value.to_string())
}

fn floor(value: usize) -> String {
    if value == 0 { "—".to_string() } else { format!("≥ {value}") }
}

impl Thickness {
    /// 放在结论旁边的一句话。
    pub fn brief(&self) -> String {
        let mut parts = vec![tf!("{} cases", "{} 个用例", self.cases + self.holdout_cases)];
        if let Some(checks) = self.checks {
            parts.push(tf!("{checks} checks", "{checks} 项检查"));
        }
        parts.push(match self.crosscheck_inputs {
            Some(inputs) => tf!("cross-check on {inputs} inputs", "交叉检验 {inputs} 份输入"),
            None => t!("no cross-check", "没有做交叉检验").to_string(),
        });
        parts.join(t!(", ", "，"))
    }

    /// 低于契约下限的项。
    pub fn shortfalls(&self, floors: &Floors) -> Vec<String> {
        let mut out = Vec::new();
        let mut check = |name: &str, actual: usize, min: usize| {
            if actual < min {
                out.push(tf!("{name}: {actual}, below the {min} the contract requires", "{name} {actual}，低于契约要求的 {min}"));
            }
        };
        check(t!("acceptance cases", "验收用例"), self.cases, floors.min_cases);
        check(t!("error-path cases", "错误路径用例"), self.error_cases, floors.min_error_cases);
        check(t!("holdout cases", "留出用例"), self.holdout_cases, floors.min_holdout_cases);
        // 还没有评估、还没有交叉检验时，另有别的原因拦着，这里不重复报。
        if let Some(checks) = self.checks {
            check(t!("checks", "检查项"), checks, floors.min_checks);
        }
        if floors.min_crosscheck_inputs > 0 {
            check(t!("cross-check inputs", "交叉检验的输入"), self.crosscheck_inputs.unwrap_or(0), floors.min_crosscheck_inputs);
        }
        out
    }

    /// 清单之外才发现的差异。
    pub fn escaped(&self) -> usize {
        self.escaped_crosscheck + self.escaped_other
    }

    pub fn escaped_text(&self) -> String {
        match (self.escaped_crosscheck, self.escaped_other) {
            (0, 0) => t!("0", "0 条").to_string(),
            (found, 0) => tf!("{found} (found by cross-check)", "{found} 条（交叉检验发现）"),
            (0, other) => tf!("{other} (found by other sources)", "{other} 条（其他来源发现）"),
            (found, other) => tf!(
                "{} (cross-check {found}, other sources {other})",
                "{} 条（交叉检验 {found}，其他来源 {other}）",
                found + other
            ),
        }
    }

    /// 报告和命令行用的表：指标、当前值、契约下限。
    pub fn rows(&self, floors: &Floors) -> Vec<(&'static str, String, String)> {
        let mut rows = vec![
            (
                t!("Acceptance cases (excluding holdout)", "验收用例（不含留出）"),
                tf!("{}, using {} distinct inputs", "{}，用到 {} 份不同的输入", self.cases, self.inputs),
                floor(floors.min_cases),
            ),
            (t!("Holdout cases", "留出用例"), self.holdout_cases.to_string(), floor(floors.min_holdout_cases)),
            (
                t!("Error-path cases (expected to exit non-zero)", "错误路径用例（预期非零退出）"),
                self.error_cases.to_string(),
                floor(floors.min_error_cases),
            ),
            (
                t!("Declared comparisons", "声明的比对"),
                tf!(
                    "{} outputs, {} properties, {} metamorphic relations, {} cases checked stage by stage, {} scientific checks",
                    "{} 个输出，{} 条性质，{} 个变形关系，{} 个用例逐阶段核对，{} 项科学检验",
                    self.outputs, self.properties, self.metamorphic, self.staged_cases, self.science
                ),
                "—".to_string(),
            ),
            (t!("Checks run by the evaluator", "评估器运行的检查项"), count(self.checks), floor(floors.min_checks)),
            (
                t!("Records compared one by one", "逐条比对的记录"),
                self.records.map_or(t!("none yet", "还没有").to_string(), |records| records.to_string()),
                "—".to_string(),
            ),
            (
                t!("Cross-check probes", "交叉检验的探测"),
                tf!(
                    "{}, declaring {} inputs, using {} / {} kinds of mutation; {} of them from the probe library",
                    "{} 个，声明 {} 份输入，用到 {} / {} 种变异；其中 {} 个来自探测库",
                    self.probes,
                    self.probe_inputs,
                    self.mutations,
                    crosscheck::MUTATIONS.len(),
                    self.shared_probes
                ),
                "—".to_string(),
            ),
            (
                t!("Inputs actually run in the cross-check", "交叉检验实际运行的输入"),
                match (self.crosscheck_inputs, self.reference_ran) {
                    (Some(inputs), Some(ran)) => tf!(
                        "{inputs}, {ran} of them adjudicated by the reference software{}",
                        "{inputs} 份，参考软件裁决 {ran} 份{}",
                        if self.crosscheck_stale { t!("; run on old code", "；针对的是旧代码") } else { "" }
                    ),
                    _ => t!("not done", "没有做").to_string(),
                },
                floor(floors.min_crosscheck_inputs),
            ),
            (
                t!("Differences found only outside the acceptance list", "清单之外才发现的差异"),
                self.escaped_text(),
                "—".to_string(),
            ),
        ];
        if self.reference_lines > 0 {
            let per_hundred = |n: usize| n as f64 * 100.0 / self.reference_lines as f64;
            rows.push((
                t!("Size relative to the reference software", "相对参考软件的规模"),
                tf!(
                    "reference software: {} lines; per hundred lines: {:.1} cases{}",
                    "参考软件 {} 行；每百行 {:.1} 个用例{}",
                    self.reference_lines,
                    per_hundred(self.cases + self.holdout_cases),
                    self.checks
                        .map_or(String::new(), |checks| tf!(", {:.1} checks", "、{:.1} 项检查", per_hundred(checks)))
                ),
                "—".to_string(),
            ));
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floors_only_bite_when_set() {
        crate::lang::set_for_thread(crate::lang::Lang::Zh);
        let thin = Thickness { cases: 3, error_cases: 0, checks: Some(12), ..Default::default() };
        assert!(thin.shortfalls(&Floors::default()).is_empty());
        let floors = Floors { min_cases: 10, min_error_cases: 1, min_checks: 12, min_crosscheck_inputs: 50, ..Default::default() };
        let short = thin.shortfalls(&floors);
        assert_eq!(short.len(), 3, "{short:?}");
        assert!(short[0].contains("验收用例 3") && short[2].contains("交叉检验的输入 0"));
        assert_eq!(thin.brief(), "3 个用例，12 项检查，没有做交叉检验");
    }
}
