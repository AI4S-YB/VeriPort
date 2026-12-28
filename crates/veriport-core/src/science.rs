//! Independent checks on small public calibration fixtures. Neither side
//! supplies the expected values. No user-supplied validation code is executed.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    checks::Case,
    eval::{CheckResult, Layer},
};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub output: String,
    pub source: String,
    pub expected: Vec<String>,
    #[serde(default)]
    pub tolerance: f64,
    #[serde(default)]
    pub check: Check,
    pub mutations: Vec<Mutation>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Check {
    #[default]
    Values,
    Handedness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mutation {
    Negate,
    SwapColumns,
    OffsetOne,
    #[serde(rename = "scale-1000")]
    Scale1000,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Evidence {
    pub source: String,
    pub reference_passed: bool,
    pub mutations: Vec<Mutation>,
}

type Table = BTreeMap<String, Vec<f64>>;

fn parse(lines: &[String]) -> Result<Table> {
    let mut table = Table::new();
    ensure!(!lines.is_empty(), "empty table");
    for line in lines {
        let mut fields = line.split_whitespace();
        let key = fields.next().context("missing row ID")?;
        let row = fields
            .map(str::parse::<f64>)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(
            !row.is_empty() && row.iter().all(|x| x.is_finite()),
            "expected finite numbers"
        );
        ensure!(
            table.insert(key.to_owned(), row).is_none(),
            "duplicate row ID"
        );
    }
    Ok(table)
}

// Signed volume of the tetrahedron in stable ID order. Translation and
// proper rotation preserve its sign. A reflection reverses it.
fn orientation(table: &Table) -> Option<bool> {
    if table.len() != 4 || table.values().any(|p| p.len() != 3) {
        return None;
    }
    let mut points = table.values();
    let origin = points.next()?;
    let mut edge = || {
        let p = points.next()?;
        Some([p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]])
    };
    let [a, b, c] = edge()?;
    let [d, e, f] = edge()?;
    let [g, h, i] = edge()?;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let scale = [a, b, c, d, e, f, g, h, i]
        .into_iter()
        .map(f64::abs)
        .fold(0., f64::max);
    (det.is_finite() && det.abs() > 1e-12 * scale.powi(3)).then_some(det > 0.)
}

impl Rule {
    fn validate(&self, case: &Case) -> Result<()> {
        ensure!(
            !case.is_holdout() && case.input.starts_with("tests/fixtures/"),
            "science requires public fixtures"
        );
        let output = case
            .outputs
            .iter()
            .find(|o| o.path == self.output)
            .context("undeclared science output")?;
        ensure!(
            output.oracle.starts_with("tests/oracle/"),
            "science requires a public capture"
        );
        crate::inputs::public(&case.input)?;
        crate::inputs::public(&output.oracle)?;
        crate::storage::relative(&self.output)?;
        ensure!(
            !self.id.is_empty()
                && self
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')),
            "invalid science id"
        );
        ensure!(!self.source.trim().is_empty(), "missing independent source");
        ensure!(
            self.tolerance.is_finite() && self.tolerance >= 0.,
            "invalid absolute tolerance"
        );
        ensure!(
            matches!(self.check, Check::Values) || self.tolerance == 0.,
            "handedness does not take a tolerance"
        );
        let expected = parse(&self.expected)?;
        ensure!(
            self.compare(&expected, &expected).is_none(),
            "invalid positive control (handedness requires four noncoplanar 3D points)"
        );
        ensure!(
            !self.mutations.is_empty(),
            "declare at least one fault injection"
        );
        let mut seen = BTreeSet::new();
        for &fault in &self.mutations {
            ensure!(seen.insert(fault), "duplicate mutation");
            let mut altered = expected.clone();
            for row in altered.values_mut() {
                if fault == Mutation::SwapColumns {
                    ensure!(row.len() >= 2, "swap-columns needs two columns");
                    row.swap(0, 1);
                } else {
                    for x in row {
                        *x = match fault {
                            Mutation::Negate => -*x,
                            Mutation::OffsetOne => *x + 1.,
                            Mutation::Scale1000 => *x * 1000.,
                            Mutation::SwapColumns => unreachable!(),
                        };
                        ensure!(x.is_finite(), "mutation overflow");
                    }
                }
            }
            ensure!(
                self.compare(&expected, &altered).is_some(),
                "undetected mutation {fault:?}: check fixture and tolerance"
            );
        }
        Ok(())
    }

    pub(crate) fn name(&self) -> String {
        let hash = crate::lock::hash_bytes(&serde_json::to_vec(self).expect("validated rule"));
        format!("{}@{}", self.id, &hash[..16])
    }

    pub(crate) fn discrepancy(&self, lines: &[String]) -> Option<String> {
        let Ok(actual) = parse(lines) else {
            return Some(t!("invalid numeric table", "数值表格式错误").into());
        };
        let expected = parse(&self.expected).expect("validated control");
        self.compare(&expected, &actual)
    }

    fn compare(&self, expected: &Table, actual: &Table) -> Option<String> {
        if !expected.keys().eq(actual.keys()) {
            return Some(t!("row IDs differ", "行标识不一致").into());
        }
        if matches!(self.check, Check::Handedness) {
            return match (orientation(expected), orientation(actual)) {
                (Some(a), Some(b)) if a == b => None,
                (Some(_), Some(_)) => Some(t!("reversed handedness", "手性反转").into()),
                _ => Some(t!("invalid or degenerate coordinates", "坐标无效或退化").into()),
            };
        }
        for (key, row) in expected {
            let other = &actual[key];
            if row.len() != other.len() {
                return Some(tf!("{key} column count differs", "{key} 列数不同"));
            }
            for (i, (x, y)) in row.iter().zip(other).enumerate() {
                if (x - y).abs() > self.tolerance {
                    let column = i + 1;
                    return Some(tf!(
                        "{key}[{column}] expected {x}, observed {y}",
                        "{key}[{column}] 预期 {x}，实测 {y}"
                    ));
                }
            }
        }
        None
    }

    pub(crate) fn result(
        &self,
        case: &Case,
        reference: &[String],
        candidate: Option<&[String]>,
    ) -> CheckResult {
        let reference_diff = self.discrepancy(reference);
        let candidate_diff = match candidate {
            Some(lines) => self.discrepancy(lines),
            None => Some(t!("run failed or output missing", "运行失败或缺少输出").into()),
        };
        let reference_passed = reference_diff.is_none();
        let passed = candidate_diff.is_none();
        let message = match (reference_passed, passed) {
            (false, false) => t!(
                "Both outputs fail the independent check. Investigate a shared error.",
                "两边均未通过独立检验，请排查共同错误。"
            ),
            (false, true) => t!(
                "Only the reference fails. Review a possible correction.",
                "只有参考软件未通过，请审查候选修复。"
            ),
            (true, false) => t!(
                "Only the candidate fails the independent check.",
                "只有移植版未通过独立检验。"
            ),
            (true, true) => "",
        };
        let mut detail = message.to_owned();
        if let Some(diff) = reference_diff {
            detail.push_str(&tf!(" Reference {diff}.", " 参考软件 {diff}。"));
        }
        if let Some(diff) = candidate_diff {
            detail.push_str(&tf!(" Candidate {diff}.", " 移植版 {diff}。"));
        }
        CheckResult {
            case: case.id.clone(),
            milestone: case.milestone.clone(),
            layer: Layer::Science,
            name: self.name(),
            passed,
            matched: u64::from(passed),
            total: 1,
            detail,
            stage: String::new(),
            science: Some(Evidence {
                source: self.source.clone(),
                reference_passed,
                mutations: self.mutations.clone(),
            }),
        }
    }
}

pub(crate) fn validate(case: &Case) -> Result<()> {
    let mut ids = BTreeSet::new();
    for rule in &case.science {
        ensure!(
            ids.insert(&rule.id),
            "{}: duplicate science id {}",
            case.id,
            rule.id
        );
        rule.validate(case)
            .with_context(|| format!("{}/science/{}", case.id, rule.id))?;
    }
    Ok(())
}

pub fn summary(results: &[CheckResult]) -> String {
    let (mut n, mut reference, mut candidate, mut faults) = (0usize, 0usize, 0usize, 0usize);
    for r in results {
        if let Some(e) = &r.science {
            n += 1;
            reference += usize::from(e.reference_passed);
            candidate += usize::from(r.passed);
            faults += e.mutations.len();
        }
    }
    if n == 0 {
        return t!("Scientific checks unverified", "科学正确性未经验证").into();
    }
    tf!("Scientific checks · reference {reference}/{n} · candidate {candidate}/{n} · injected faults detected {faults}/{faults}",
        "科学检验通过数 · 参考软件 {reference}/{n} · 移植版 {candidate}/{n} · 检出注入错误 {faults}/{faults}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handedness_survives_proper_rotation_but_catches_mirrors() {
        let case: Case = serde_yaml_ng::from_str(
            r#"
id: landmarks
input: tests/fixtures/landmarks
outputs: [{ path: xyz, oracle: tests/oracle/landmarks/xyz }]
science:
  - id: orientation
    check: handedness
    output: xyz
    source: right-handed basis
    expected: ["O 0 0 0", "X 1 0 0", "Y 0 1 0", "Z 0 0 1"]
    mutations: [negate, swap-columns]
"#,
        )
        .unwrap();
        validate(&case).unwrap();
        let rule = &case.science[0];
        let rows = |s: &str| s.lines().map(String::from).collect::<Vec<_>>();
        let rotated = rows("Z 3 2 2\nO 3 2 1\nY 2 2 1\nX 3 3 1");
        let mirror = rows("O 0 0 0\nX -1 0 0\nY 0 1 0\nZ 0 0 1");
        let flat = rows("O 0 0 0\nX 1 0 0\nY 0 1 0\nZ 1 1 0");
        assert!(rule.discrepancy(&rotated).is_none());
        for bad in [
            &mirror,
            &flat,
            &rows("O 0 0 0"),
            &rows("X NaN"),
            &rows("X 1\nX 1"),
        ] {
            assert!(rule.discrepancy(bad).is_some());
        }
        assert!(rule.result(&case, &rotated, Some(&rotated)).passed);
        assert!(!rule.result(&case, &rotated, None).passed);
        let result = rule.result(&case, &rotated, Some(&mirror));
        assert!(result.science.unwrap().reference_passed && !result.passed);
    }
}
