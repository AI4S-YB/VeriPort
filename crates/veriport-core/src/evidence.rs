//! A validator prepares a content-addressed manifest. Only its supervisor
//! publishes it. The atomic lock replacement is the sole commit point.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    attest, checks, crosscheck, effort,
    lock::{self, LockFile},
    project, steady, storage, Project,
};

type Files = BTreeMap<String, String>;

#[derive(Serialize, Deserialize)]
struct Ready {
    milestone: String,
    declarations: BTreeSet<String>,
    files: Files,
    contract: String,
}

fn manifest(project: &Project, milestone: &str) -> PathBuf {
    project.path(&format!(
        "veriport/.ready-{}.busy",
        lock::hash_bytes(milestone.as_bytes())
    ))
}

fn handoff(project: &Project, id: &str) -> Result<Ready> {
    let bytes = fs::read(manifest(project, id))
        .with_context(|| format!("run veriport prepare {id} --file <case-or-probe.yaml> first"))?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Scheduling hint only. Even a stale manifest needs attention. Never use
/// this check instead of reconstructing and verifying the handoff to seal.
pub(crate) fn pending_handoff(project: &Project, id: &str, locked: &LockFile) -> bool {
    handoff(project, id).is_ok_and(|ready| {
        ready.milestone == id && ready.declarations.iter().any(|path| !locked.evidence.contains_key(path))
    })
}

fn include_tree(project: &Project, input: &str, names: &mut BTreeSet<String>) -> Result<()> {
    let path = storage::check_path(&project.root, input)?;
    ensure!(path.is_dir(), "missing input directory {input}");
    for file in lock::walk(&path)? {
        names.insert(format!("{input}/{file}"));
    }
    Ok(())
}

fn scope(
    project: &Project,
    milestone: &str,
    declarations: &BTreeSet<String>,
    locked: &LockFile,
    controls_only: bool,
) -> Result<BTreeSet<String>> {
    ensure!(
        project.milestones()?.iter().any(|m| m.id == milestone),
        "unknown milestone {milestone}"
    );
    ensure!(
        !declarations.is_empty(),
        "name at least one case or probe file"
    );
    let mut names = declarations.clone();
    for rel in declarations {
        let (parent, _) = rel
            .rsplit_once('/')
            .context("expected an acceptance list")?;
        ensure!(
            [checks::CASES_DIR, crosscheck::PROBES_DIR].contains(&parent)
                && (rel.ends_with(".yaml") || rel.ends_with(".yml")),
            "expected a case or probe YAML file: {rel}"
        );
        ensure!(
            storage::check_path(&project.root, rel)?.is_file(),
            "missing {rel}"
        );
        let cases = checks::load_where(&project.root, |path| path == rel)?;
        let probes = crosscheck::load_where(&project.root, |path| path == rel)?;
        ensure!(
            !cases.is_empty() || !probes.is_empty(),
            "empty declaration {rel}"
        );
        if controls_only {
            ensure!(
                probes.is_empty() && cases.iter().all(|case| {
                    case.input.starts_with("tests/fixtures/")
                        && !case.science.is_empty()
                        && case.references().all(|path| path.starts_with("tests/oracle/"))
                }),
                "{}", tf!(
                    "{milestone}: prepare only public scientific controls in separate case files before including them ({rel})",
                    "{milestone}：请先单独准备只含公开科学对照的用例文件，再随另一里程碑一起校验（{rel}）"
                )
            );
        }
        for case in cases {
            ensure!(
                case.milestone == milestone,
                "{rel}: {} does not belong to {milestone}",
                case.id
            );
            for script in case.shared_helpers()? {
                ensure!(
                    storage::check_path(&project.root, &script)?.is_file(),
                    "{}: missing shared fixture helper {script}", case.id
                );
                names.insert(script);
            }
            if case.is_holdout() {
                continue;
            }
            include_tree(project, &case.input, &mut names)?;
            for reference in case.references() {
                let path = storage::check_path(&project.root, reference)?;
                ensure!(path.is_file(), "{}: missing {reference}", case.id);
                names.insert(reference.to_string());
                // Preserve the whole real capture, including the second run.
                if let Some(dir) = reference.rsplit_once('/').map(|pair| pair.0) {
                    for parent in Path::new(dir)
                        .ancestors()
                        .filter(|p| !p.as_os_str().is_empty())
                    {
                        if project.root.join(parent).join(steady::RUN_FILE).is_file() {
                            include_tree(
                                project,
                                &parent.to_string_lossy().replace('\\', "/"),
                                &mut names,
                            )?;
                            break;
                        }
                    }
                }
            }
        }
        for probe in probes {
            ensure!(
                probe.milestone == milestone,
                "{rel}: {} does not belong to {milestone}",
                probe.id
            );
            include_tree(project, &probe.input, &mut names)?;
        }
    }
    validate_declarations(project, locked, |rel| declarations.contains(rel))?;
    // Shared template files have fixed names, never take unrelated hand-written files.
    for rel in [
        checks::CANDIDATE_FILE,
        "tests/oracle/README.md",
        "tests/fixtures/README.md",
        "tests/acceptance/README.md",
        "holdout/README.md",
    ] {
        if project.path(rel).is_file() {
            names.insert(rel.into());
        }
    }
    let allowed = lock::glob_set(&project.guard()?.lock.evidence)?;
    for rel in &names {
        ensure!(allowed.is_match(rel), "outside configured evidence: {rel}");
    }
    Ok(names)
}

fn validate_declarations(project: &Project, locked: &LockFile, selected: impl Fn(&str) -> bool) -> Result<()> {
    let select = |rel: &str| selected(rel) || locked.evidence.contains_key(rel);
    let cases = checks::load_where(&project.root, select)?;
    checks::validate(&checks::Checks { cases, ..Default::default() })?;
    crosscheck::load_where(&project.root, select)?;
    Ok(())
}

fn digests(project: &Project, files: &BTreeSet<String>) -> Result<Files> {
    files
        .iter()
        .map(|path| {
            Ok((
                path.clone(),
                lock::hash_file(&storage::check_path(&project.root, path)?)?,
            ))
        })
        .collect()
}

pub fn prepare(project: &Project, milestone: &str, paths: &[String]) -> Result<usize> {
    let _writer = project.exclusive("lock")?;
    lock::require_intact(project)?;
    let locked = lock::load(project)?;
    let declarations = paths
        .iter()
        .map(|p| storage::relative(p))
        .collect::<Result<_>>()?;
    let names = scope(project, milestone, &declarations, &locked, false)?;
    let ready = Ready {
        milestone: milestone.into(),
        declarations,
        files: digests(project, &names)?,
        contract: attest::contract_hash(project)?,
    };
    storage::atomic(&manifest(project, milestone), &serde_json::to_vec(&ready)?)?;
    Ok(names.len())
}

pub(crate) fn selection(project: &Project, id: &str, locked: &LockFile) -> Result<Files> {
    verified(project, id, locked, false)
}

fn verified(project: &Project, id: &str, locked: &LockFile, controls_only: bool) -> Result<Files> {
    let ready = handoff(project, id)?;
    ensure!(
        ready.milestone == id && ready.contract == attest::contract_hash(project)?,
        "stale manifest for {id}"
    );
    let names = scope(project, id, &ready.declarations, locked, controls_only)?;
    ensure!(
        digests(project, &names)? == ready.files,
        "evidence changed since prepare {id}, inspect and prepare again"
    );
    Ok(ready.files)
}

/// Compare both the bytes and their ownership across validation. A shared
/// fixture is published once but belongs to every manifest that cites it.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct Batch {
    pub(crate) files: Files,
    owners: BTreeMap<String, BTreeSet<String>>,
}

pub(crate) fn batch(project: &Project, ids: &[String], locked: &LockFile) -> Result<Batch> {
    ensure!(!ids.is_empty(), "expected a primary milestone");
    let mut batch = Batch::default();
    for (index, id) in ids.iter().enumerate() {
        ensure!(!batch.owners.contains_key(id), "duplicate milestone {id}");
        effort::require_idle_validators(project, Some(id))?;
        let files = verified(project, id, locked, index > 0)?;
        batch.owners.insert(id.clone(), files.keys().cloned().collect());
        for (path, hash) in files {
            if let Some(old) = batch.files.insert(path, hash.clone()) {
                ensure!(old == hash, "inconsistent shared evidence for {id}");
            }
        }
    }
    if ids.len() > 1 {
        // Separate manifests can each be valid yet reuse the same case ID.
        validate_declarations(project, locked, |rel| batch.files.contains_key(rel))?;
    }
    Ok(batch)
}

/// Suggestions confer no trust. Only explicitly selected, verified handoffs
/// can participate in validation. No commands or remote jobs are run here.
pub fn suggest_controls(project: &Project, milestone: &str) -> Result<Vec<String>> {
    lock::require_intact(project)?;
    let locked = lock::load(project)?;
    let primary = selection(project, milestone, &locked)?;
    let cases = checks::load_where(&project.root, |rel| primary.contains_key(rel) || locked.evidence.contains_key(rel))?;
    let issues = crate::refissue::load_all(project)?;
    let missing = crate::eval::validation::unexposed(project, &issues, cases.iter())?;
    let mut suggested = Vec::new();
    if missing.is_empty() {
        return Ok(suggested);
    }
    let mut names: BTreeSet<_> = cases.into_iter().map(|case| case.id).collect();
    for id in project.milestones()?.into_iter().map(|m| m.id) {
        if id == milestone || !pending_handoff(project, &id, &locked)
            || effort::require_idle_validators(project, Some(&id)).is_err()
        {
            continue;
        }
        let Ok(files) = verified(project, &id, &locked, true) else { continue };
        let controls = checks::load_where(&project.root, |rel| files.contains_key(rel) && !locked.evidence.contains_key(rel))?;
        if controls.iter().any(|case| names.contains(&case.id)) {
            continue;
        }
        // Merely naming the issue is not enough: the reference must actually
        // fail a control that cites it. The combined audit still checks basis.
        let remaining = crate::eval::validation::unexposed(project, &issues, controls.iter())?;
        if missing.iter().any(|issue| !remaining.iter().any(|other| other.id == issue.id)) {
            names.extend(controls.into_iter().map(|case| case.id));
            suggested.push(id);
        }
    }
    Ok(suggested)
}

/// Versioned private store. The host keeps its own vault, outside every
/// checkout, submission, shadow, and git snapshot.
pub(crate) fn vault(project: &Project) -> PathBuf {
    let scope = lock::hash_bytes(project.root.to_string_lossy().as_bytes());
    attest::config_dir().join("vault").join(scope)
}

pub(crate) fn object(home: &Path, hash: &str) -> Result<PathBuf> {
    ensure!(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid evidence hash"
    );
    storage::check_path(home, &format!("objects/{}/{hash}", &hash[..2]))
}

pub(crate) fn put(home: &Path, source: &Path, expected: &str) -> Result<()> {
    let target = object(home, expected)?;
    if target.is_file() {
        ensure!(
            lock::hash_file(&target)? == expected,
            "damaged snapshot {}",
            target.display()
        );
        return Ok(());
    }
    let dir = target.parent().context("missing object directory")?;
    storage::private_dir(dir)?;
    let scratch = storage::Scratch::new(dir)?;
    let draft = scratch.0.join("part");
    let mut out = storage::private_new(&draft)?;
    std::io::copy(&mut fs::File::open(source)?, &mut out)?;
    out.sync_all()?;
    drop(out);
    ensure!(
        lock::hash_file(&draft)? == expected,
        "file changed during seal: {}",
        source.display()
    );
    fs::rename(draft, target)?;
    Ok(())
}

pub(crate) fn preserve(project: &Project, locked: &LockFile) -> Result<()> {
    let home = vault(project);
    storage::private_dir(&home)?;
    for (rel, hash) in locked
        .evidence
        .iter()
        .chain(locked.contract.iter().flat_map(|c| &c.files))
    {
        put(&home, &storage::check_path(&project.root, rel)?, hash)?;
    }
    receipt(&home, locked)
}

fn receipt(home: &Path, locked: &LockFile) -> Result<()> {
    let bytes = serde_json::to_vec(locked)?;
    let digest = lock::hash_bytes(&bytes);
    storage::atomic(
        &home.join("manifests").join(format!("{digest}.json")),
        &bytes,
    )
}

pub fn seal(project: &Project, milestone: &str) -> Result<(Vec<String>, steady::Survey)> {
    seal_many(project, &[milestone.to_owned()])
}

/// Seal one milestone with explicitly named, prepared scientific controls.
/// All checks finish before the single lock replacement, including those for
/// any additional controls. An empty list never implies whole-project mode.
pub fn seal_many(project: &Project, milestones: &[String]) -> Result<(Vec<String>, steady::Survey)> {
    publish(project, Some(milestones), true)
}

/// An independent evaluation receives all public evidence in one archive.
/// Sealed files cannot be replaced, so the limit has to be checked first.
fn require_transferable(project: &Project, locked: &LockFile, files: &BTreeMap<String, String>) -> Result<()> {
    if !project.contract()?.acceptance.require_independent {
        return Ok(());
    }
    // Leave room for the source code and the contract.
    const ROOM: u64 = 16 * 1024 * 1024;
    let limit = crate::transport::MAX_BYTES as u64 - ROOM;
    let public = |rel: &&String| !rel.to_lowercase().starts_with("holdout/");
    let mut sizes = Vec::new();
    for rel in locked.evidence.keys().filter(|rel| !files.contains_key(*rel)).chain(files.keys()).filter(public) {
        // A tar entry has a header and is padded to 512 bytes.
        let bytes = fs::metadata(storage::check_path(&project.root, rel)?)?.len().div_ceil(512) * 512 + 512;
        sizes.push((bytes, rel, files.contains_key(rel)));
    }
    let total: u64 = sizes.iter().map(|(bytes, ..)| bytes).sum();
    if total <= limit {
        return Ok(());
    }
    sizes.retain(|(.., new)| *new);
    sizes.sort_by(|a, b| b.cmp(a));
    let mib = |bytes: u64| bytes.div_ceil(1024 * 1024);
    let largest: Vec<String> = sizes.iter().take(5).map(|(bytes, rel, _)| format!("  {} MiB  {rel}", mib(*bytes))).collect();
    anyhow::bail!(
        "{}",
        tf!(
            "nothing was sealed: with these files the public evidence is {} MiB, and an independent evaluation accepts at most {} MiB in one submission, so veriport submit would refuse it\n{}\nCapture a smaller dataset for the acceptance case (it only has to run long enough to be timed) and measure the large one with veriport bench",
            "没有封存任何文件：加上这些文件，公开证据共 {} MiB，而独立评估一次最多接收 {} MiB，veriport submit 会拒收\n{}\n验收用例换一份小一些的数据重新采集（够计时即可），大数据用 veriport bench 测",
            mib(total),
            mib(limit),
            largest.join("\n")
        )
    )
}

pub(crate) fn publish(
    project: &Project,
    milestones: Option<&[String]>,
    validate: bool,
) -> Result<(Vec<String>, steady::Survey)> {
    let _validation = project.exclusive("validation-gate")?;
    if milestones.is_none() {
        effort::require_idle_validators(project, None)?;
    }
    // A scoped seal can only see complete inputs that have already been
    // handed off. In-flight runs write outside the project.
    let _gate = milestones
        .is_none()
        .then(|| storage::capture_gate(project, true))
        .transpose()?;
    let writer = project.exclusive("lock")?;
    lock::require_intact(project)?;
    let mut locked = lock::load(project)?;
    let previous = serde_json::to_vec(&locked)?;
    let prepared = match milestones {
        Some(ids) => batch(project, ids, &locked)?,
        None => Batch {
            files: digests(
                project,
                &lock::evidence_files(project)?
                    .into_iter()
                    .filter(|p| !locked.evidence.contains_key(p))
                    .collect(),
            )?,
            ..Default::default()
        },
    };
    let files = &prepared.files;
    let survey = if validate {
        require_transferable(project, &locked, files)?;
        let mut survey = steady::survey_where(project, |rel| files.contains_key(rel))?;
        steady::require_stable(&survey)?;
        let selected = files
            .keys()
            .filter(|path| {
                path.starts_with("tests/acceptance/cases/") && !locked.evidence.contains_key(*path)
            })
            .cloned()
            .collect::<Vec<_>>();
        // Remote validation must not hold the project publication lock.
        drop(writer);
        survey.relations = crate::eval::validation::inspect(project, &selected)?;
        survey.relations.require_valid()?;
        survey
    } else {
        drop(writer);
        steady::Survey::default()
    };
    let _writer = project.exclusive("lock")?;
    ensure!(
        previous == serde_json::to_vec(&lock::load(project)?)?,
        "lock changed during validation"
    );
    let mut changed = false;
    if let Some(ids) = milestones {
        ensure!(
            batch(project, ids, &locked)? == prepared,
            "ready manifest changed during validation"
        );
        // A secondary control never completes a milestone's ordinary list.
        // Account also for earlier global seals which did not track owners.
        let existing: BTreeSet<_> = if ids.len() > 1 {
            checks::load_where(&project.root, |rel| locked.evidence.contains_key(rel))?
                .into_iter().map(|case| case.milestone).collect()
        } else {
            BTreeSet::new()
        };
        for (id, owned) in prepared.owners {
            if id != ids[0] {
                if !existing.contains(&id) {
                    changed |= locked.control_only.insert(id.clone());
                }
            } else if owned.iter().any(|rel| rel.starts_with("tests/acceptance/cases/") && !locked.evidence.contains_key(rel)) {
                changed |= locked.control_only.remove(&id);
            }
            let group = locked.milestones.entry(id).or_default();
            let before = group.len();
            group.extend(owned);
            changed |= group.len() != before;
        }
    }
    let mut added = Vec::new();
    let home = vault(project);
    for (path, hash) in prepared.files {
        if let Some(old) = locked.evidence.get(&path) {
            ensure!(*old == hash, "sealed evidence changed: {path}");
            continue;
        }
        let source = storage::check_path(&project.root, &path)?;
        put(&home, &source, &hash)?;
        ensure!(
            lock::hash_file(&source)? == hash,
            "evidence changed before publication: {path}"
        );
        locked.evidence.insert(path.clone(), hash);
        added.push(path);
    }
    if changed || !added.is_empty() {
        locked.version = 1;
        // An interrupted operation leaves an unreferenced manifest. A reader
        // always sees either the complete old or the complete new lock.
        ensure!(
            previous == serde_json::to_vec(&lock::load(project)?)?,
            "lock changed during publication"
        );
        ensure!(
            lock::verify(project, &locked)?.intact(),
            "files changed during publication"
        );
        receipt(&home, &locked)?;
        lock::save(project, &locked)?;
    }
    Ok((added, survey))
}

#[derive(Debug, Serialize)]
pub struct Damage {
    pub path: String,
    pub expected: String,
    pub current: Option<String>,
    pub source: Option<PathBuf>,
    pub restored: bool,
}

/// Preview is read-only, including when no vault exists. Apply restores
/// exact bytes only, retaining each displaced file before replacing it.
pub fn recover(
    project: &Project,
    milestone: Option<&str>,
    from: Option<&Path>,
    apply: bool,
) -> Result<Vec<Damage>> {
    let _validation = apply
        .then(|| project.exclusive("validation-gate"))
        .transpose()?;
    if apply {
        effort::require_idle_validators(project, None)?;
    }
    let _gate = apply
        .then(|| storage::capture_gate(project, true))
        .transpose()?;
    let _writer = apply.then(|| project.exclusive("lock")).transpose()?;
    let locked = lock::load(project)?;
    let filter = milestone
        .map(|m| {
            locked
                .milestones
                .get(m)
                .with_context(|| format!("no recorded manifest for {m}"))
        })
        .transpose()?;
    let home = vault(project);
    let backup = from.map(crate::backup::Source::open).transpose()?;
    let mut plan = Vec::new();
    for (rel, expected) in locked
        .evidence
        .iter()
        .chain(locked.contract.iter().flat_map(|c| &c.files))
    {
        if filter.is_some_and(|set| !set.contains(rel)) {
            continue;
        }
        let target = storage::check_path(&project.root, rel)?;
        let current = target
            .try_exists()?
            .then(|| lock::hash_file(&target))
            .transpose()?;
        if current.as_ref() == Some(expected) {
            continue;
        }
        let mut paths = vec![object(&home, expected)?];
        if let Some(backup) = &backup {
            paths.extend(backup.locate(rel, expected)?);
        }
        let source = paths
            .into_iter()
            .find(|p| p.is_file() && lock::hash_file(p).as_ref().ok() == Some(expected));
        plan.push(Damage {
            path: rel.clone(),
            expected: expected.clone(),
            current,
            source,
            restored: false,
        });
    }
    if apply && !plan.is_empty() {
        let journal = home
            .join("recovery")
            .join(format!("{}.json", project::unique()));
        for entry in &plan {
            if let Some(hash) = &entry.current {
                put(
                    &home,
                    &storage::check_path(&project.root, &entry.path)?,
                    hash,
                )?;
            }
        }
        storage::atomic(&journal, &serde_json::to_vec(&plan)?)?;
        for entry in &mut plan {
            if let Some(source) = &entry.source {
                let bytes = fs::read(source)?;
                ensure!(
                    lock::hash_bytes(&bytes) == entry.expected,
                    "recovery source changed"
                );
                let target = storage::check_path(&project.root, &entry.path)?;
                let current = target
                    .try_exists()?
                    .then(|| lock::hash_file(&target))
                    .transpose()?;
                ensure!(
                    current == entry.current,
                    "{} changed during recovery",
                    entry.path
                );
                storage::atomic(&target, &bytes)?;
                put(&home, &target, &entry.expected)?;
                entry.restored = true;
            }
        }
        storage::atomic(&journal, &serde_json::to_vec(&plan)?)?;
        let report = lock::check(project)?;
        crate::events::record(
            project,
            "recover",
            format!(
                "Recovered {} files",
                plan.iter().filter(|e| e.restored).count()
            ),
            format!(
                "{} files still damaged",
                report.missing.len() + report.modified.len()
            ),
        );
    }
    Ok(plan)
}
