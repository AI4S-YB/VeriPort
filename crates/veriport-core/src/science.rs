//! Independent checks on small public calibration fixtures. Neither side
//! supplies the expected values. No user-supplied validation code is executed.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    checks::Case,
    eval::{CheckResult, Layer},
    refissue::Issue,
    Project,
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
    // The rule's name hashes its serialized form. The fields below stay out of
    // it when empty, so rules sealed before they existed keep their names.
    /// Where the original documentation defines the quantity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<Basis>,
    /// Recorded issues of the reference (R0001) that this control exposes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
    /// Recorded issues that no control exposes, stated openly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaves_out: Vec<String>,
}

/// A passage of the reference software's own documentation or paper. `specs/`
/// does not qualify: it describes what the reference does, errors included.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Basis {
    pub file: String,
    pub quote: String,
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
    /// The candidate fails with exactly the reference's values: a faithful
    /// port of a reference defect, not a mistake in the port.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<Basis>,
    /// Recorded issues of the reference that the control names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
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
        if let Some(basis) = &self.basis {
            ensure!(
                crate::storage::relative(&basis.file)?.starts_with("references/"),
                "basis must quote the original documentation under references/"
            );
            ensure!(!squeeze(&basis.quote).is_empty(), "empty basis quote");
        }
        let mut named = BTreeSet::new();
        for id in self.issues.iter().chain(&self.leaves_out) {
            ensure!(
                matches!(crate::rulings::kind(id), Some(crate::rulings::Kind::Issue)),
                "not the ID of a reference issue: {id}"
            );
            ensure!(named.insert(id), "issue {id} listed twice");
        }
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
        let inherited = !reference_passed
            && candidate.is_some_and(|lines| {
                matches!((parse(reference), parse(lines)), (Ok(a), Ok(b)) if a == b)
            });
        let message = match (reference_passed, passed) {
            (false, false) if inherited => t!(
                "The port reproduces an error of the reference software. The researcher decides whether to keep it.",
                "移植版照原样复现了参考软件的错误，保留还是改正由研究者决定。"
            ),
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
                inherited,
                basis: self.basis.clone(),
                issues: self.issues.clone(),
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

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether the expected values can have come from somewhere other than the
/// program under test. Returns what contradicts that.
pub(crate) fn circular(project: &Project, rule: &Rule) -> Option<String> {
    // These describe or record what the reference does, so a control derived
    // from them agrees with the reference by construction.
    if let Some(place) = ["specs/", "tests/oracle/", "decisions/"].into_iter().find(|place| rule.source.contains(place)) {
        return Some(tf!(
            "the source cites {place}, which follows the reference software's actual behavior, errors included. Derive the expected values from its original documentation, a paper or independent mathematics",
            "出处引用了 {place}，那里写的是参考软件的实际行为，连错误一起。期望值要从它的原始文档、论文或独立的数学推导得出"
        ));
    }
    let basis = rule.basis.as_ref()?;
    let bytes = crate::storage::check_path(&project.root, &basis.file).and_then(|path| Ok(std::fs::read(path)?));
    if bytes.as_ref().is_ok_and(|bytes| is_program(&basis.file, bytes)) {
        return Some(tf!(
            "the basis {} is program source, which shows what the program does and not what is right. Quote the documentation or a paper. If nothing defines the quantity, leave basis out: the control is then reported as unknown correctness",
            "依据 {} 是程序源码，只说明程序怎么算，不说明怎么算才对。请引用文档或论文；如果没有任何资料定义这个量，就不写 basis，报告会标为正确性未知",
            basis.file
        ));
    }
    match bytes.map(|bytes| squeeze(&String::from_utf8_lossy(&bytes))) {
        Ok(text) if text.contains(&squeeze(&basis.quote)) => None,
        Ok(_) => Some(tf!("the quoted basis is not in {}", "{} 里没有所引用的原文", basis.file)),
        Err(error) => Some(tf!("cannot read the basis {}: {error:#}", "无法读取依据 {}：{error:#}", basis.file)),
    }
}

/// Comments in the program cannot vouch for the program.
fn is_program(file: &str, bytes: &[u8]) -> bool {
    const CODE: [&str; 38] = [
        "sh", "bash", "zsh", "ksh", "csh", "awk", "sed", "py", "pyx", "pl", "pm", "r", "jl", "m", "c", "h", "cc", "cpp", "cxx", "hh", "hpp", "rs", "go",
        "java", "scala", "kt", "js", "ts", "f", "f77", "f90", "f95", "lua", "rb", "php", "nf", "smk", "sql",
    ];
    let ext = std::path::Path::new(file).extension().map(|ext| ext.to_string_lossy().to_lowercase()).unwrap_or_default();
    bytes.starts_with(b"#!") || CODE.contains(&ext.as_str())
}

/// Recorded issues that say the reference's results are wrong. A control that
/// is right about the affected quantity cannot pass the reference.
fn disputes_results(issue: &Issue) -> bool {
    matches!(issue.kind.as_str(), "bug" | "inconsistency")
        && matches!(issue.affects_results.as_str(), "yes" | "true")
        && issue.handling != "excluded"
}

/// The documentation says otherwise and the researcher has not ruled. An agent
/// cannot declare such an issue untestable on its own.
pub fn needs_control(issue: &Issue) -> bool {
    disputes_results(issue) && issue.kind == "inconsistency" && issue.pending()
}

/// Issues about wrong results that no control exposes. `rules` pairs each rule
/// with whether the reference passes it: only a failing one exposes anything.
pub fn unexposed<'a>(issues: &'a [Issue], rules: &[(&Rule, bool)]) -> Vec<&'a Issue> {
    issues
        .iter()
        .filter(|issue| disputes_results(issue))
        .filter(|issue| !rules.iter().any(|(rule, passed)| !passed && rule.issues.contains(&issue.id)))
        .collect()
}

/// What is wrong with a control in view of the recorded issues.
pub(crate) fn contradictions(rule: &Rule, passed: bool, issues: &[Issue], unexposed: &[&Issue]) -> Vec<String> {
    let mut found = Vec::new();
    for id in rule.issues.iter().chain(&rule.leaves_out) {
        if !issues.iter().any(|issue| issue.id == *id) {
            found.push(tf!("{id} is not recorded (veriport issue list)", "没有 {id} 这条记录（veriport issue list）"));
        }
    }
    if !passed {
        return found;
    }
    for id in &rule.issues {
        found.push(tf!(
            "it names {id}, but the reference software passes it, so it expects the wrong values too",
            "它写明针对 {id}，参考软件却通过了，说明期望值也是错的"
        ));
    }
    let silent: Vec<&str> = unexposed
        .iter()
        .map(|issue| issue.id.as_str())
        .filter(|id| !rule.issues.iter().chain(&rule.leaves_out).any(|known| known == id))
        .collect();
    let waved: Vec<&str> =
        unexposed.iter().filter(|issue| needs_control(issue) && rule.leaves_out.contains(&issue.id)).map(|issue| issue.id.as_str()).collect();
    if !waved.is_empty() {
        found.push(tf!(
            "leaves_out does not cover {0}: the documentation contradicts these results. Add a control with the documented values, which the reference software is meant to fail, or seal without this control until the researcher has ruled (veriport decide)",
            "{0} 不能写进 leaves_out：文档与这些结果矛盾。请按文档的定义加一项检验，参考软件本来就应该通不过；或者先不带这项检验封存，等研究者裁决（veriport decide）",
            waved.join(t!(", ", "、"))
        ));
    }
    if !silent.is_empty() {
        found.push(tf!(
            "the reference software passes it, although its results are recorded as wrong ({}) and no control exposes that. Take the expected values from the original documentation and list the issues under issues, or list them under leaves_out if this control cannot show them",
            "参考软件通过了它，但 {} 已登记为影响结果的错误，没有任何检验能发现。按原始文档推导期望值，并把编号写进 issues；这项检验确实测不到的，写进 leaves_out",
            silent.join(t!(", ", "、"))
        ));
    }
    found
}

pub fn summary(results: &[CheckResult]) -> String {
    let (mut n, mut reference, mut candidate, mut faults, mut unknown) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for r in results {
        if let Some(e) = &r.science {
            n += 1;
            // Agreement with values of unknown origin is not evidence.
            let founded = e.basis.is_some();
            reference += usize::from(e.reference_passed && founded);
            candidate += usize::from(r.passed && founded);
            unknown += usize::from(!founded && (e.reference_passed || r.passed));
            faults += e.mutations.len();
        }
    }
    if n == 0 {
        return t!("Scientific checks unverified", "科学正确性未经验证").into();
    }
    let mut text = tf!("Scientific checks · reference {reference}/{n} · candidate {candidate}/{n} · injected faults detected {faults}/{faults}",
        "科学检验通过数 · 参考软件 {reference}/{n} · 移植版 {candidate}/{n} · 检出注入错误 {faults}/{faults}");
    if unknown > 0 {
        text.push_str(&tf!(
            " · correctness unknown, not counted as passed: {unknown} (no original definition quoted)",
            " · 正确性未知、不计入通过：{unknown} 项（没有引用原始定义）"
        ));
    }
    text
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
