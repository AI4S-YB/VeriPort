//! Run the reference against the rule before sealing the rule. Only public
//! fixtures and explicitly pinned, site-installed programs can be replayed.
use super::*;
use crate::{environment, evidence, inputs, jobs, lock, replay, science, storage, Project};
use anyhow::ensure;
use std::collections::BTreeSet;

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct Audit {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_alerts: Vec<String>,
    pub passed: Vec<String>,
    pub conflicts: Vec<String>,
    pub unverified: Vec<String>,
}

impl Audit {
    pub fn require_valid(&self) -> Result<()> {
        ensure!(
            self.conflicts.is_empty(),
            "{}:\n  {}",
            t!(
                "Reference validation failed, nothing sealed",
                "参考程序自验证失败，未封存"
            ),
            self.conflicts.join("\n  ")
        );
        Ok(())
    }
}

pub fn declarations(project: &Project, milestone: Option<&str>) -> Result<Vec<String>> {
    let locked = lock::load(project)?;
    let selected = match milestone {
        Some(id) => evidence::selection(project, id, &locked)?
            .into_keys()
            .collect::<Vec<_>>(),
        None => lock::evidence_files(project)?,
    };
    Ok(selected
        .into_iter()
        .filter(|s| {
            s.starts_with("tests/acceptance/cases/")
                && (s.ends_with(".yaml") || s.ends_with(".yml"))
        })
        .collect())
}

fn pinned(project: &Project, case: &Case) -> Result<ReferenceRun> {
    ensure!(!case.is_holdout(), "private case belongs to evaluator");
    ensure!(
        case.reference_run.starts_with("tests/oracle/")
            && case.input.starts_with("tests/fixtures/"),
        "expected a public capture and fixture"
    );
    let path = storage::check_path(&project.root, &case.reference_run)?;
    let run: ReferenceRun =
        serde_json::from_slice(&fs::read(path).context("missing reference_run")?)?;
    ensure!(
        !run.program_sha256.is_empty(),
        "capture a new version with --replayable"
    );
    ensure!(!case.exposes_answers(), "answers inside input");
    for reference in case.references() {
        ensure!(
            reference.starts_with("tests/oracle/"),
            "unapproved oracle path"
        );
        storage::check_path(&project.root, reference)?;
    }
    Ok(run)
}

fn cases(project: &Project, files: &[String]) -> Result<Vec<Case>> {
    let cases = checks::load_where(&project.root, |rel| files.iter().any(|s| s == rel))?;
    let data = Checks {
        cases,
        ..Default::default()
    };
    checks::validate(&data)?;
    Ok(data.cases)
}

/// Resolve the actual transfer before authorization. Include the case file,
/// not other declarations in the same directory, and never a holdout tree.
pub fn files(project: &Project, selected: &[String]) -> Result<Vec<String>> {
    let mut names = BTreeSet::new();
    for path in selected {
        let mut needed = false;
        for case in cases(project, std::slice::from_ref(path))? {
            if case.metamorphic.is_empty() || pinned(project, &case).is_err() {
                continue;
            }
            needed = true;
            names.extend(inputs::tree(&project.root, &case.input)?);
            for rel in case.references() {
                names.extend(inputs::tree(&project.root, rel)?);
            }
        }
        if needed {
            names.insert(path.clone());
        }
    }
    Ok(names.into_iter().collect())
}

pub fn inspect(project: &Project, selected: &[String]) -> Result<Audit> {
    let cases = cases(project, selected)?;
    // Only read public captures here. A scientific discrepancy must stay
    // reproducible, so retain the capture and flag it without refusing to seal.
    let mut passed = vec![];
    let mut alerts = vec![];
    let mut conflicts = vec![];
    let mut unverified = vec![];
    // An issue may already be exposed by a control sealed earlier.
    let sealed = lock::load(project)?.evidence;
    let known = checks::load_where(&project.root, |rel| {
        sealed.contains_key(rel) && !selected.iter().any(|s| s == rel)
    })?;
    let mut rules = vec![];
    for case in cases.iter().chain(&known) {
        for rule in &case.science {
            rules.push((rule, reference_discrepancy(project, case, rule)?.is_none()));
        }
    }
    let issues = crate::refissue::load_all(project)?;
    let unexposed = science::unexposed(&issues, &rules);
    for case in &cases {
        for rule in &case.science {
            let id = format!("{}/science/{}", case.id, rule.name());
            let diff = reference_discrepancy(project, case, rule)?;
            conflicts.extend(
                science::circular(project, rule)
                    .into_iter()
                    .chain(science::contradictions(rule, diff.is_none(), &issues, &unexposed))
                    .map(|problem| format!("{id}: {problem}")),
            );
            if rule.basis.is_none() {
                unverified.push(tf!(
                    "{id}: no passage quoted under basis, the researcher has to check the source",
                    "{id}：没有用 basis 引用原文，出处要由研究者核对"
                ));
            }
            if let Some(diff) = diff {
                alerts.push(format!("{id}: {diff}"));
            } else {
                passed.push(id);
            }
        }
    }
    let mut audit = inspect_relations(project, selected, cases)?;
    audit.passed.extend(passed);
    audit.reference_alerts.extend(alerts);
    audit.conflicts.extend(conflicts);
    audit.unverified.extend(unverified);
    Ok(audit)
}

fn reference_discrepancy(project: &Project, case: &Case, rule: &science::Rule) -> Result<Option<String>> {
    let output = case
        .outputs
        .iter()
        .find(|o| o.path == rule.output)
        .context("missing science output")?;
    let lines = compare::read_lines(&storage::check_path(&project.root, &output.oracle)?)?;
    Ok(rule.discrepancy(&lines))
}

fn inspect_relations(project: &Project, selected: &[String], cases: Vec<Case>) -> Result<Audit> {
    if !cases.iter().any(|case| !case.metamorphic.is_empty()) {
        return Ok(Audit::default());
    }
    if environment::route(&project.root)?.development()?.is_none() {
        return local(project, cases);
    }
    let names = files(project, selected)?;
    // Case YAML may include both replayable and historical cases. Only the
    // former have their inputs in the archive. Classify the rest locally.
    let mut skipped = Audit::default();
    for case in &cases {
        if case.metamorphic.is_empty() {
            continue;
        }
        if let Err(reason) = pinned(project, case) {
            unverified(&mut skipped, case, &format!("{reason:#}"));
        }
    }
    if names.is_empty() {
        return Ok(skipped);
    }
    let mut remote = jobs::validate(project, names).context(
        "review validation inputs with veriport env preview --for validate [--milestone ID]",
    )?;
    for item in skipped.unverified {
        if !remote
            .unverified
            .iter()
            .any(|s| s.split_once(':').map(|v| v.0) == item.split_once(':').map(|v| v.0))
        {
            remote.unverified.push(item)
        }
    }
    for item in skipped.conflicts {
        if !remote.conflicts.contains(&item) {
            remote.conflicts.push(item)
        }
    }
    Ok(remote)
}

fn unverified(audit: &mut Audit, case: &Case, reason: &str) {
    audit.unverified.push(format!("{}: {reason}", case.id));
    if !case.is_holdout()
        && case
            .metamorphic
            .iter()
            .any(|rule| !rule.reference_outputs.is_empty())
    {
        audit.conflicts.push(format!(
            "{}: reference_outputs requires verified replay",
            case.id
        ));
    }
}

pub(crate) fn on_worker(project: &Project) -> Result<Audit> {
    local(project, checks::load(&project.root)?.cases)
}

fn local(project: &Project, cases: Vec<Case>) -> Result<Audit> {
    let data = Checks {
        cases,
        ..Default::default()
    };
    let mut audit = Audit::default();
    let scratch = storage::Scratch::new(&std::env::temp_dir())?;
    let runner = Runner {
        checks: &data,
        evidence: project.root.clone(),
        candidate: scratch.0.join("empty"),
        work: scratch.0.clone(),
        sandbox: sandbox::detect("auto")?,
        strict: false,
        launch: Default::default(),
    };
    for case in data
        .cases
        .iter()
        .filter(|case| !case.metamorphic.is_empty())
    {
        let run = match pinned(project, case) {
            Ok(run) if replay::permitted(&run) => run,
            Ok(_) => {
                unverified(
                    &mut audit,
                    case,
                    "check VERIPORT_REFERENCE_DIR and installed program digest",
                );
                continue;
            }
            Err(error) => {
                unverified(&mut audit, case, &format!("{error:#}"));
                continue;
            }
        };
        let input = scratch.0.join(&case.id).join("input");
        stage_tree(
            &storage::check_path(&project.root, &case.input)?,
            &input,
            &[],
        )?;
        let Some(base) = runner.reference_variant(case, &run, &input, "baseline") else {
            audit.conflicts.push(format!(
                "{}: reference no longer runs with the recorded exit code",
                case.id
            ));
            continue;
        };
        let capture = Path::new(&case.reference_run)
            .parent()
            .context("invalid capture root")?;
        for (idx, spec) in case.outputs.iter().enumerate() {
            let name = Path::new(&spec.oracle)
                .strip_prefix(capture)
                .context("output outside reference capture")?;
            let lines = compare::read_lines(&base.out.join(name))?;
            let lines = compare::without_prefixes(lines, &spec.ignore_prefixes);
            if !compare::compare(
                spec.compare,
                spec.tolerance,
                &runner.oracle_lines(case, idx)?,
                &lines,
            )
            .passed()
            {
                audit.conflicts.push(format!(
                    "{}: reference no longer reproduces {}",
                    case.id, spec.oracle
                ));
            }
        }
        if !case.stages.is_empty()
            && stages::first_divergence(
                &stages::load(&project.path(&case.stages))?,
                &stages::load(&base.trace)?,
            )
            .is_some()
        {
            audit
                .conflicts
                .push(format!("{}: stage counts changed", case.id));
        }
        for (index, rule) in case.metamorphic.iter().enumerate() {
            let id = format!(
                "{}/metamorphic/{}",
                case.id,
                stable_name(Layer::Metamorphic, &case.relation_name(rule))
            );
            let dir = scratch
                .0
                .join(&case.id)
                .join(format!("transformed-{index}"));
            stage_tree(&input, &dir, &[PathBuf::from(&rule.file)])?;
            transform::apply(
                rule,
                &storage::check_path(&input, &rule.file)?,
                &storage::check_path(&dir, &rule.file)?,
            )?;
            let Some(variant) = runner.reference_variant(case, &run, &dir, &format!("ref{index}"))
            else {
                audit
                    .conflicts
                    .push(format!("{id}: reference failed on transformed input"));
                continue;
            };
            // A reference-defined output must be reproducible in a second
            // independent run. It cannot be compared to itself.
            let repeated = if rule.reference_outputs.is_empty() {
                None
            } else {
                runner.reference_variant(case, &run, &dir, &format!("repeat{index}"))
            };
            let result = runner.compare_relation(
                case,
                rule,
                &base.out,
                &variant.out,
                repeated.as_ref().map(|v| v.out.as_path()),
                true,
            );
            if result.passed() {
                audit.passed.push(id)
            } else {
                audit.conflicts.push(format!(
                    "{id}: {} different of {} ({})",
                    result.total.saturating_sub(result.matched),
                    result.total,
                    result.first_diff.unwrap_or_default()
                ));
            }
        }
    }
    Ok(audit)
}
