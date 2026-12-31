//! Run the reference against the rule before sealing the rule. Only public
//! fixtures can be replayed. A worker runs explicitly pinned, site-installed
//! programs only. The computer that captured a result repeats its own command,
//! as `veriport crosscheck` does with the reference command of a probe.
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
    Ok(case_files(selected.into_iter()))
}

fn case_files(selected: impl Iterator<Item = String>) -> Vec<String> {
    selected
        .filter(|s| {
            s.starts_with("tests/acceptance/cases/")
                && (s.ends_with(".yaml") || s.ends_with(".yml"))
        })
        .collect()
}

/// Determine the same explicit scope for a remote transfer preview as for
/// validation. An unrelated prepared or still-changing case never enters it.
pub fn declarations_many(project: &Project, milestones: &[String]) -> Result<Vec<String>> {
    lock::require_intact(project)?;
    let prepared = evidence::batch(project, milestones, &lock::load(project)?)?;
    Ok(case_files(prepared.files.into_keys()))
}

/// Validate the primary handoff together with additional scientific controls.
/// Publication repeats every check. A successful preview is never a permit.
pub fn inspect_prepared(project: &Project, milestones: &[String]) -> Result<Audit> {
    let _gate = project.exclusive("validation-gate")?;
    let snapshot = || -> Result<_> {
        let _writer = project.exclusive("lock")?;
        lock::require_intact(project)?;
        let locked = lock::load(project)?;
        Ok((serde_json::to_vec(&locked)?, evidence::batch(project, milestones, &locked)?))
    };
    let before = snapshot()?;
    let selected = case_files(before.1.files.keys().cloned());
    let audit = inspect(project, &selected)?;
    ensure!(snapshot()? == before, "evidence changed during validation");
    Ok(audit)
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
    let issues = crate::refissue::load_all(project)?;
    let unexposed = unexposed(project, &issues, cases.iter().chain(&known))?;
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

pub(crate) fn unexposed<'a, 'c>(
    project: &Project,
    issues: &'a [crate::refissue::Issue],
    cases: impl Iterator<Item = &'c Case>,
) -> Result<Vec<&'a crate::refissue::Issue>> {
    let mut rules = vec![];
    for case in cases {
        for rule in &case.science {
            rules.push((rule, reference_discrepancy(project, case, rule)?.is_none()));
        }
    }
    Ok(science::unexposed(issues, &rules))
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
        return here(project, cases);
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
        let id = |text: &str| text.split([':', '：']).next().map(str::to_owned);
        if !remote.conflicts.iter().any(|known| id(known) == id(&item)) {
            remote.conflicts.push(item)
        }
    }
    Ok(remote)
}

/// A relation nobody tried on the reference may be one it does not satisfy.
/// Once sealed, only a port that departs from the reference can pass it. Only
/// the evaluator has the holdout inputs, so those stay unverified.
fn unverified(audit: &mut Audit, case: &Case, reason: &str) {
    audit.unverified.push(format!("{}: {reason}", case.id));
    if !case.is_holdout() {
        audit.conflicts.push(tf!(
            "{}: its metamorphic relations were not tried on the reference software ({reason}). Make that possible, or leave the relations out",
            "{}：变形关系没有在参考软件上试过（{reason}）。让它能试，或者去掉这些关系",
            case.id
        ));
    }
}

/// The capture a relation can be tried with, on the computer that made it.
fn repeatable(project: &Project, case: &Case) -> Result<ReferenceRun> {
    ensure!(!case.is_holdout(), "private case belongs to evaluator");
    ensure!(
        !case.reference_run.is_empty(),
        "{}",
        t!("the case has no reference_run", "用例没有填 reference_run")
    );
    ensure!(!case.exposes_answers(), "answers inside input");
    let path = storage::check_path(&project.root, &case.reference_run)?;
    let run: ReferenceRun =
        serde_json::from_slice(&fs::read(path).context("missing reference_run")?)?;
    // Local capture can repeat a legacy command. Evaluation only replays
    // a pinned program for outputs that need a transformed reference.
    if case.metamorphic.iter().any(|rule| !rule.reference_outputs.is_empty()) {
        ensure!(replay::permitted(&run), "{}", t!(
            "reference_outputs cannot be replayed at evaluation. Capture with --replayable and check the exact program in VERIPORT_REFERENCE_DIR before sealing",
            "评估时无法重放 reference_outputs。请用 --replayable 采集并确认 VERIPORT_REFERENCE_DIR 中的程序指纹一致，再封存"
        ));
    }
    ensure!(
        run.host == crate::attest::hostname() && run.platform == crate::proof::platform(),
        "{}",
        t!(
            "captured on another computer, capture it here into a new directory",
            "参考结果是在另一台机器上采集的，请在这里重新采集到新目录"
        )
    );
    ensure!(
        run.command.contains("{input}"),
        "{}",
        t!(
            "the captured command does not use {input}, so it would not see the transformed file",
            "采集命令没有用 {input}，读不到变换后的文件"
        )
    );
    let capture = Path::new(&case.reference_run).parent().context("invalid capture root")?;
    ensure!(
        case.outputs.iter().all(|output| Path::new(&output.oracle).starts_with(capture)),
        "{}",
        t!(
            "some outputs come from another capture than reference_run, split them into another case",
            "有些输出不是 reference_run 那次采集的，请拆成另一个用例"
        )
    );
    ensure!(
        run.program_sha256.is_empty()
            || replay::program(&run.command).is_ok_and(|hash| hash == run.program_sha256),
        "{}",
        t!(
            "the reference program is missing or not the one that was captured",
            "参考程序不在，或者与采集时的不是同一个"
        )
    );
    Ok(run)
}

/// Repeat the captures the way they were made: the original input against the
/// saved results, then each transformed input against the relation.
fn here(project: &Project, cases: Vec<Case>) -> Result<Audit> {
    let mut audit = Audit::default();
    let scratch = storage::Scratch::new(&std::env::temp_dir())?;
    let data = Checks {
        cases,
        ..Default::default()
    };
    let runner = Runner {
        checks: &data,
        evidence: project.root.clone(),
        candidate: scratch.0.join("empty"),
        work: scratch.0.clone(),
        sandbox: Sandbox::None,
        strict: false,
        launch: Default::default(),
    };
    for case in data.cases.iter().filter(|case| !case.metamorphic.is_empty()) {
        let run = match repeatable(project, case) {
            Ok(run) => run,
            Err(error) => {
                unverified(&mut audit, case, &format!("{error:#}"));
                continue;
            }
        };
        let work = scratch.0.join(&case.id);
        let repeat = |input: &Path, label: &str| -> Result<PathBuf> {
            let out = work.join(label);
            fs::create_dir_all(&out)?;
            capture_into(&project.root, input, &out, &run.command, case.exit_code, true, !run.program_sha256.is_empty())?;
            Ok(out)
        };
        let input = storage::check_path(&project.root, &case.input)?;
        let base = match repeat(&input, "baseline") {
            Ok(base) => base,
            Err(error) => {
                audit.conflicts.push(format!("{}: {error:#}", case.id));
                continue;
            }
        };
        if let Err(error) = reproduces(&runner, case, &base, &base.join("stages.json"), &mut audit) {
            audit.conflicts.push(format!("{}: {error:#}", case.id));
        }
        for (index, rule) in case.metamorphic.iter().enumerate() {
            let id = relation_id(case, rule);
            let dir = work.join(format!("transformed-{index}"));
            transformed(rule, &input, &dir)?;
            let tried = repeat(&dir, &format!("ref{index}")).and_then(|variant| {
                let again = (!rule.reference_outputs.is_empty())
                    .then(|| repeat(&dir, &format!("repeat{index}")))
                    .transpose()?;
                Ok(runner.compare_relation(case, rule, &base, &variant, again.as_deref(), true))
            });
            match tried {
                Ok(result) => judge(&mut audit, id, result),
                Err(error) => audit.conflicts.push(refuted(&id, &format!("{error:#}"))),
            }
        }
    }
    Ok(audit)
}

fn relation_id(case: &Case, rule: &checks::Metamorphic) -> String {
    format!(
        "{}/metamorphic/{}",
        case.id,
        stable_name(Layer::Metamorphic, &case.relation_name(rule))
    )
}

fn transformed(rule: &checks::Metamorphic, input: &Path, dir: &Path) -> Result<()> {
    stage_tree(input, dir, &[PathBuf::from(&rule.file)])?;
    transform::apply(
        rule,
        &storage::check_path(input, &rule.file)?,
        &storage::check_path(dir, &rule.file)?,
    )
}

fn refuted(id: &str, detail: &str) -> String {
    tf!(
        "{id}: the reference software itself does not satisfy this relation, so a faithful port cannot either. Leave the relation out: {detail}",
        "{id}：参考软件自己就不满足这条关系，忠实的移植版也不可能满足。去掉这条关系：{detail}"
    )
}

fn judge(audit: &mut Audit, id: String, result: Comparison) {
    if result.passed() {
        audit.passed.push(id);
    } else {
        audit.conflicts.push(refuted(
            &id,
            &format!(
                "{} different of {} ({})",
                result.total.saturating_sub(result.matched),
                result.total,
                result.first_diff.unwrap_or_default()
            ),
        ));
    }
}

/// The repeated reference has to give the saved results again.
fn reproduces(runner: &Runner, case: &Case, out: &Path, trace: &Path, audit: &mut Audit) -> Result<()> {
    let capture = Path::new(&case.reference_run)
        .parent()
        .context("invalid capture root")?;
    for (idx, spec) in case.outputs.iter().enumerate() {
        let name = Path::new(&spec.oracle)
            .strip_prefix(capture)
            .context("output outside reference capture")?;
        let lines = compare::without_prefixes(compare::read_lines(&out.join(name))?, &spec.ignore_prefixes);
        if !compare::compare(spec.compare, spec.tolerance, &runner.oracle_lines(case, idx)?, &lines).passed() {
            audit.conflicts.push(format!(
                "{}: reference no longer reproduces {}",
                case.id, spec.oracle
            ));
        }
    }
    // The stage counts may come from a separate capture of an instrumented copy.
    if Path::new(&case.stages).starts_with(capture)
        && stages::first_divergence(&stages::load(&runner.evidence.join(&case.stages))?, &stages::load(trace)?).is_some()
    {
        audit
            .conflicts
            .push(format!("{}: stage counts changed", case.id));
    }
    Ok(())
}

pub(crate) fn on_worker(project: &Project) -> Result<Audit> {
    let data = Checks {
        cases: checks::load(&project.root)?.cases,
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
        reproduces(&runner, case, &base.out, &base.trace, &mut audit)?;
        for (index, rule) in case.metamorphic.iter().enumerate() {
            let id = relation_id(case, rule);
            let dir = scratch
                .0
                .join(&case.id)
                .join(format!("transformed-{index}"));
            transformed(rule, &input, &dir)?;
            let Some(variant) = runner.reference_variant(case, &run, &dir, &format!("ref{index}"))
            else {
                audit.conflicts.push(refuted(&id, "reference failed on transformed input"));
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
            judge(&mut audit, id, result);
        }
    }
    Ok(audit)
}
