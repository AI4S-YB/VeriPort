//! Read-only migration preflight. Never take a writer lease, consume an
//! actor marker, contact an endpoint, replay a command, or refresh a report.
use crate::{
    attest, backup, branches, checks, crosscheck, effort, environment, eval, evidence, inputs,
    jobs, lock, project, proof, replay, rulings, steady, storage, Project,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Serialize)]
pub struct Audit {
    pub lock_sha256: Option<String>,
    pub lock_version: u32,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub sealed: usize,
    pub unsealed: Vec<String>,
    pub unassigned: Vec<String>,
    pub damage: Vec<evidence::Damage>,
    pub public_files: usize,
    pub backup_matches: Option<usize>,
    pub report_sha256: Option<String>,
    pub open_branches: BTreeMap<String, String>,
    pub pending_jobs: BTreeMap<String, jobs::Phase>,
    pub pending_schedules: BTreeMap<String, crate::hosted::Phase>,
    pub duplicate_questions: BTreeMap<String, Vec<String>>,
    pub references: References,
    pub attestations: Vec<History>,
    pub blockers: Vec<String>,
    pub evaluation_only: Vec<String>,
    pub review: Vec<String>,
    pub preserve: Vec<PathBuf>,
}

#[derive(Debug, Default, Serialize)]
pub struct References {
    pub total: usize,
    pub wsl: Vec<String>,
    pub absolute: Vec<String>,
    pub portable_declarations: Vec<String>,
    pub needs_review: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct History {
    pub file: String,
    pub version: u32,
    pub independent: bool,
    pub requires_retest: Option<String>,
}

impl Audit {
    fn check<T>(&mut self, label: &str, result: Result<T>) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(error) => {
                self.blockers.push(format!("{label} · {error:#}"));
                None
            }
        }
    }

    pub fn summary(&self) -> String {
        let mut lines = vec![
            t!("Read-only migration preview", "只读体检与迁移预览").into(),
            tf!(
                "Lock v{} · {} sealed · {} damaged · {} unsealed · {} without recorded ownership",
                "锁版本 {} · 已封存 {} · 受损 {} · 未封存 {} · 未登记归属 {}",
                self.lock_version,
                self.sealed,
                self.damage.len(),
                self.unsealed.len(),
                self.unassigned.len()
            ),
            tf!(
                "{} open worktrees · {} unfinished jobs · {} assessment records",
                "开放工作树 {} · 未完成任务 {} · 历史评估 {}",
                self.open_branches.len(),
                self.pending_jobs.len() + self.pending_schedules.len(),
                self.attestations.len()
            ),
            tf!(
                "{} captures · {} WSL · {} absolute paths · {} portable declarations (no replay)",
                "公开采集 {} · WSL {} · 绝对路径 {} · 可移植声明 {}（未重放）",
                self.references.total,
                self.references.wsl.len(),
                self.references.absolute.len(),
                self.references.portable_declarations.len()
            ),
        ];
        if let Some(count) = self.backup_matches {
            lines.push(tf!(
                "Backup matches {count}/{} public files",
                "备份与公开文件匹配 {count}/{}",
                self.public_files
            ));
        }
        for (title, issues) in [
            (t!("Blockers", "迁移阻塞"), &self.blockers),
            (
                t!("Independent evaluation only", "只影响独立验收"),
                &self.evaluation_only,
            ),
            (t!("Review", "待核对"), &self.review),
        ] {
            lines.push(format!("\n{title} ({})", issues.len()));
            lines.extend(issues.iter().map(|s| format!("  • {s}")));
        }
        for rows in self.duplicate_questions.values() {
            lines.extend(rows.iter().cloned());
        }
        for damage in &self.damage {
            lines.push(format!(
                "{} · {} · {}",
                damage.path,
                damage.expected,
                if damage.source.is_some() {
                    t!("matching original available", "有匹配原件")
                } else {
                    t!("original needed", "缺原件")
                }
            ));
        }
        for (m, dir) in &self.open_branches {
            lines.push(format!("{m} · {dir}"));
        }
        for (id, phase) in &self.pending_schedules {
            lines.push(format!("hosted · {id} · {phase:?}"));
        }
        for (id, phase) in &self.pending_jobs {
            lines.push(format!("{id} · {phase:?}"));
        }
        lines.push(t!("Preserve the project, Git refs, worktrees, reports and local state before migration. See audit --json for all paths.",
            "迁移前请备份项目、Git 引用、工作树、原报告及用户状态。运行 audit --json 查看完整清单。").into());
        lines.join("\n")
    }
}

fn declarations(p: &Project, a: &mut Audit, locked: Option<&lock::LockFile>) {
    let ids = a
        .check(project::MILESTONES, p.needs())
        .map(|rows| rows.into_iter().map(|(m, _)| m.id).collect::<BTreeSet<_>>());
    for folder in [checks::CASES_DIR, crosscheck::PROBES_DIR] {
        let names = (|| -> Result<Vec<String>> {
            let dir = storage::check_path(&p.root, folder)?;
            if !dir.try_exists()? {
                return Ok(Vec::new());
            }
            let mut files = Vec::new();
            for entry in fs::read_dir(dir)? {
                let name = entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("invalid filename"))?;
                if name.ends_with(".yaml") || name.ends_with(".yml") {
                    files.push(format!("{folder}/{name}"));
                }
            }
            files.sort();
            Ok(files)
        })();
        let Some(files) = a.check(folder, names) else {
            continue;
        };
        let mut seen = BTreeMap::new();
        for rel in files {
            let read = || -> Result<Vec<(String, String)>> {
                let bytes = fs::read(storage::check_path(&p.root, &rel)?)?;
                if folder == checks::CASES_DIR {
                    let file: checks::CaseFile = serde_yaml_ng::from_slice(&bytes)?;
                    let list = checks::Checks {
                        cases: file.cases,
                        ..Default::default()
                    };
                    checks::validate(&list)?;
                    Ok(list
                        .cases
                        .into_iter()
                        .map(|case| (case.id, case.milestone))
                        .collect())
                } else {
                    let file: crosscheck::ProbeFile = serde_yaml_ng::from_slice(&bytes)?;
                    crosscheck::validate(&file.probes)?;
                    Ok(file
                        .probes
                        .into_iter()
                        .map(|probe| (probe.id, probe.milestone))
                        .collect())
                }
            };
            let Some(items) = a.check(&rel, read()) else {
                continue;
            };
            let mut owners = BTreeSet::new();
            for (id, milestone) in items {
                if let Some(another) = seen.insert(id.clone(), rel.clone()) {
                    a.blockers.push(tf!(
                        "Duplicate {id} in {another} and {rel}",
                        "{another} 与 {rel} 的编号 {id} 重复"
                    ));
                }
                owners.insert(milestone);
            }
            if owners.len() != 1
                || owners
                    .iter()
                    .any(|m| m.is_empty() || ids.as_ref().is_some_and(|known| !known.contains(m)))
            {
                a.review.push(tf!("{rel} · empty, unknown or mixed milestones {owners:?}. Review before scoped sealing.",
                    "{rel} · 里程碑为空、未知或混合 {owners:?}，分阶段封存前请核对。"));
            }
            if let Some(lock) = locked {
                for (m, paths) in &lock.milestones {
                    if paths.contains(&rel) && (owners.len() != 1 || !owners.contains(m)) {
                        a.blockers.push(tf!(
                            "{rel} · ownership differs from locked milestone {m}",
                            "{rel} · 与原锁登记的里程碑 {m} 不符"
                        ));
                    }
                }
            }
        }
    }
}

fn build_inputs(p: &Project, a: &mut Audit) -> Result<()> {
    storage::check_path(&p.root, checks::CANDIDATE_FILE)?;
    let candidate = checks::candidate(&p.root)?;
    if let Some(selection) = a.check("sources", inputs::audit_sources(&p.root)) {
        a.blockers.extend(selection.problems);
    }
    a.check("unit_fixtures", inputs::fixtures(&p.root, &candidate));
    // Only scan public unit test text. Literal strings are a hint, not a
    // substitute for building and testing a clean archive.
    let tests = storage::check_path(&p.root, "tests")?;
    if !tests.is_dir() {
        return Ok(());
    }
    let mut files = Vec::new();
    for item in fs::read_dir(&tests)? {
        let item = item?;
        if item.path().extension().is_some_and(|s| s == "rs") {
            files.push(format!("tests/{}", item.file_name().to_string_lossy()));
        }
    }
    let unit = storage::check_path(&p.root, "tests/unit")?;
    if unit.is_dir() {
        files.extend(
            lock::walk(&unit)?
                .into_iter()
                .filter(|s| s.ends_with(".rs"))
                .map(|s| format!("tests/unit/{s}")),
        );
    }
    files.sort();
    let mut missing = BTreeSet::new();
    for rel in files {
        let text = fs::read_to_string(storage::check_path(&p.root, &rel)?)?;
        for part in text.split("tests/fixtures/").skip(1) {
            let first = part
                .split(|c: char| !c.is_alphanumeric() && !".-_".contains(c))
                .next()
                .unwrap_or("");
            if first.is_empty() {
                continue;
            }
            let folder = format!("tests/fixtures/{first}");
            if !candidate
                .unit_fixtures
                .iter()
                .any(|s| s == &folder || s.starts_with(&format!("{folder}/")))
            {
                missing.insert(tf!(
                    "{rel} · possible undeclared unit_fixtures path {folder}",
                    "{rel} · 可能未在 unit_fixtures 中声明 {folder}"
                ));
            }
        }
    }
    a.review.extend(missing);
    Ok(())
}

fn history(p: &Project, a: &mut Audit, clean: bool) -> Result<()> {
    storage::check_path(&p.root, attest::EVALUATOR)?;
    storage::check_path(&p.root, attest::ATTESTATIONS_DIR)?;
    let config = attest::evaluator_config(p)?;
    let independent = p.contract()?.acceptance.require_independent;
    if let Err(error) = proof::validate_config(&config) {
        a.evaluation_only.push(error.to_string());
    }
    if independent || proof::strict(&config) {
        if config.public_keys.is_empty()
            || config
                .public_keys
                .iter()
                .any(|s| attest::from_hex::<32>(s).is_err())
        {
            a.evaluation_only.push(
                t!(
                    "Missing or malformed evaluator public_keys",
                    "验收方 public_keys 为空或格式错误"
                )
                .into(),
            );
        }
        if config.remote.trim().is_empty() {
            a.evaluation_only.push(
                t!(
                    "Set the evaluator remote project or directory",
                    "验收方 remote 项目名或目录为空"
                )
                .into(),
            );
        }
        if proof::strict(&config) {
            let host = environment::route(&p.root)?.evaluator;
            if config.ssh.is_empty() || host.as_ref().is_none_or(|h| h.ssh != config.ssh) {
                a.evaluation_only.push(
                    t!(
                        "Select the approved SSH evaluator in the execution profile",
                        "请在环境预设中选择已批准的 SSH 验收方"
                    )
                    .into(),
                );
            }
        } else {
            a.review.push(
                t!(
                    "Legacy evaluator policy. Review isolation and identity before adopting v2.",
                    "沿用旧版验收策略，升级 v2 前请审阅隔离条件与受信身份。"
                )
                .into(),
            );
        }
    }
    let (items, rejected) = attest::load_all(p)?;
    a.review.extend(rejected);
    if items.is_empty() {
        return Ok(());
    }
    let fingerprints = (|| -> Result<_> {
        ensure!(
            clean,
            "{}",
            t!("Resolve preflight blockers first", "请先处理体检阻塞项")
        );
        let spec = checks::candidate(&p.root)?;
        Ok((
            attest::candidate_hash(&p.root, &spec.sources)?,
            attest::contract_hash(p)?,
        ))
    })();
    for item in items {
        let check = || -> Result<()> {
            let (code, contract) = fingerprints
                .as_ref()
                .map_err(|e| anyhow::anyhow!("{e:#}"))?;
            ensure!(&item.body.contract == contract, "contract changed");
            ensure!(&item.body.candidate == code, "source changed");
            proof::applicable(p, &item.body, item.trust)
        };
        a.attestations.push(History {
            file: item.file,
            version: item.body.version,
            independent: item.trust == attest::Trust::Independent,
            requires_retest: check().err().map(|e| e.to_string()),
        });
    }
    let count = a
        .attestations
        .iter()
        .filter(|x| x.requires_retest.is_some())
        .count();
    if count > 0 {
        a.review.push(tf!(
            "Keep {count} historical assessments separate from current results",
            "保留 {count} 份不适用于当前状态的历史评估"
        ));
    }
    Ok(())
}

fn activity(p: &Project, a: &mut Audit) {
    a.check("publisher", storage::verify_owner(p));
    a.check(
        "validator",
        storage::check_path(&p.root, "veriport/.validations.busy")
            .and_then(|_| effort::require_idle_validators(p, None)),
    );
    if let Some(registry) = a.check(
        branches::FILE,
        storage::check_path(&p.root, branches::FILE).and_then(|_| branches::load(p)),
    ) {
        for (m, b) in registry.into_iter().filter(|(_, b)| b.is_open()) {
            if !b.conflicts.is_empty() {
                a.blockers.push(tf!(
                    "{m} · unresolved conflicts in {}",
                    "{m} · 未处理冲突 {}",
                    b.conflicts.join(", ")
                ));
            }
            a.preserve.push(PathBuf::from(&b.dir));
            a.open_branches.insert(m, b.dir);
        }
        if !a.open_branches.is_empty() {
            a.review.push(
                t!(
                    "Back up all open worktrees and uncommitted files",
                    "请备份开放工作树及未提交文件"
                )
                .into(),
            );
        }
    }
    if let Some(records) = a.check("jobs", jobs::list(p)) {
        for status in records {
            if matches!(
                status.phase,
                jobs::Phase::Sending
                    | jobs::Phase::Queued
                    | jobs::Phase::Running
                    | jobs::Phase::Unknown
            ) {
                a.pending_jobs.insert(status.id, status.phase);
            }
        }
        if !a.pending_jobs.is_empty() {
            a.blockers.push(
                t!(
                    "Reconcile unfinished job IDs before migration",
                    "迁移前请先核对未完成的任务编号"
                )
                .into(),
            );
        }
    }
    if let Some(Some((folder, records))) = a.check("hosted", crate::hosted::audit_queue(p)) {
        a.preserve.push(folder);
        for job in records {
            if !job.phase.terminal() || job.phase == crate::hosted::Phase::Unknown {
                a.pending_schedules.insert(job.id, job.phase);
            }
        }
        if !a.pending_schedules.is_empty() {
            a.blockers.push(
                t!(
                    "Reconcile the scheduler queue before migration",
                    "迁移前请核对托管队列"
                )
                .into(),
            );
        }
    }
    let rows = storage::check_path(&p.root, rulings::QUEUE).and_then(|path| {
        if path.try_exists()? {
            fs::read_to_string(path)?;
        }
        Ok(rulings::duplicates(p))
    });
    if let Some(rows) = a.check(rulings::QUEUE, rows) {
        for id in rows.keys() {
            a.blockers.push(tf!(
                "Duplicate question {id}. Review original rows and decisions.",
                "问题编号 {id} 重复，请核对所有原文与历史决定。"
            ));
        }
        a.duplicate_questions = rows;
    }
}

pub fn inspect(p: &Project, from: Option<&Path>) -> Audit {
    let home = attest::config_dir();
    let mut a = Audit {
        preserve: vec![
            p.root.clone(),
            p.path(".git"),
            p.path(project::LOCK),
            p.path(project::REPORT),
            p.path(attest::ATTESTATIONS_DIR),
            p.path("decisions"),
            environment::path(),
            home.join("jobs"),
            home.join("workcopies"),
            evidence::vault(p),
        ],
        ..Default::default()
    };
    let source = from.and_then(|path| a.check("backup", backup::Source::open(path)));
    let locked = a.check(project::LOCK, read_lock(p)).map(|(locked, sha)| {
        a.lock_sha256 = Some(sha);
        locked
    });
    a.check("environments.yaml", environment::route(&p.root));
    let guard = a.check(
        project::GUARD,
        storage::check_path(&p.root, project::GUARD).and_then(|_| p.guard()),
    );
    if let Some(lock) = &locked {
        inspect_lock(p, &mut a, lock, source.as_ref(), guard.is_some());
    }
    let read_report = || -> Result<_> {
        let path = storage::check_path(&p.root, project::REPORT)?;
        path.try_exists()?
            .then(|| lock::hash_file(&path))
            .transpose()
    };
    a.report_sha256 = a.check(project::REPORT, read_report()).flatten();
    activity(p, &mut a);
    let contract = a.check(
        project::CONTRACT,
        storage::check_path(&p.root, project::CONTRACT).and_then(|_| p.contract()),
    );
    if a.check(
        project::MILESTONES,
        storage::check_path(&p.root, project::MILESTONES),
    )
    .is_some()
    {
        declarations(p, &mut a, locked.as_ref());
    }
    if let Err(e) = build_inputs(p, &mut a) {
        a.blockers
            .push(format!("{} · {e:#}", checks::CANDIDATE_FILE));
    }
    if contract.is_some() {
        let clean = a.blockers.is_empty();
        if let Err(e) = history(p, &mut a, clean) {
            a.evaluation_only
                .push(format!("{} · {e:#}", attest::EVALUATOR));
        }
    }
    if let Some(before) = &a.lock_sha256 {
        if !read_lock(p).is_ok_and(|(_, after)| &after == before) {
            a.blockers.push(
                t!(
                    "Lock changed while reading. Repeat the audit.",
                    "读取期间锁已变化，请重新体检。"
                )
                .into(),
            );
        }
    }
    a
}

fn read_lock(p: &Project) -> Result<(lock::LockFile, String)> {
    let path = storage::check_path(&p.root, project::LOCK)?;
    let bytes = fs::read(path).context(t!(
        "Missing lock. Check the original project or complete approval first",
        "未找到锁文件，请核对原项目或先完成契约批准"
    ))?;
    let locked: lock::LockFile = serde_json::from_slice(&bytes)?;
    Ok((locked, lock::hash_bytes(&bytes)))
}

fn inspect_run(a: &mut Audit, rel: &str, path: &Path) -> Result<()> {
    let r = &mut a.references;
    r.total += 1;
    let run: eval::ReferenceRun = serde_json::from_slice(&fs::read(path)?)?;
    let cmd = run.command.replace('\\', "/").to_ascii_lowercase();
    if cmd.contains("wsl.exe") || cmd.split_whitespace().any(|w| w == "wsl") {
        r.wsl.push(rel.into());
    }
    if cmd.contains("/mnt/")
        || cmd.contains("/home/")
        || cmd
            .split_whitespace()
            .any(|w| w.trim_start_matches(['\'', '"']).starts_with('/'))
        || cmd
            .as_bytes()
            .windows(3)
            .any(|w| w[0].is_ascii_alphabetic() && &w[1..] == b":/")
    {
        r.absolute.push(rel.into());
    }
    if run.program_sha256.len() == 64
        && run.program_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        && replay::portable_name(&run.command).is_ok()
    {
        r.portable_declarations.push(rel.into());
    } else {
        r.needs_review.push(rel.into());
    }
    Ok(())
}

fn exact(path: &Path, hash: &str) -> Result<bool> {
    Ok(path.is_file() && lock::hash_file(path)? == hash)
}

fn inspect_lock(
    p: &Project,
    a: &mut Audit,
    locked: &lock::LockFile,
    from: Option<&backup::Source>,
    guard_available: bool,
) {
    a.lock_version = locked.version;
    if locked.version != 1 {
        a.blockers
            .push(t!("Unknown lock version", "未知锁版本").into());
    }
    if let Some(contract) = &locked.contract {
        a.approved_by = Some(contract.approved_by.clone());
        a.approved_at = Some(contract.approved_at.clone());
        if contract.files.is_empty() || contract.approved_by.trim().is_empty() {
            a.blockers
                .push(t!("Incomplete contract lock", "契约锁信息不完整").into());
        }
    } else {
        a.blockers
            .push(t!("No approved contract", "契约尚未批准").into());
    }
    let owned: BTreeSet<_> = locked.milestones.values().flatten().collect();
    a.sealed = locked.evidence.len();
    a.unassigned = locked
        .evidence
        .keys()
        .filter(|s| !owned.contains(s))
        .cloned()
        .collect();
    if !a.unassigned.is_empty() {
        a.review.push(t!("Review legacy evidence ownership before milestone recovery. Do not infer ownership from filenames.",
            "按里程碑恢复前核对旧证据归属，请勿按文件名推断。").into());
    }
    if let Some(all) = guard_available
        .then(|| a.check(project::GUARD, lock::evidence_files(p)))
        .flatten()
    {
        a.unsealed = all
            .into_iter()
            .filter(|s| !locked.evidence.contains_key(s))
            .collect();
        if !a.unsealed.is_empty() {
            a.review.push(
                t!(
                    "Review unsealed files before preparing each milestone",
                    "按里程碑准备前请核对未封存文件"
                )
                .into(),
            );
        }
    }
    a.backup_matches = from.map(|_| 0);
    let home = evidence::vault(p);
    let mut names = BTreeSet::new();
    for (rel, expected) in locked
        .evidence
        .iter()
        .chain(locked.contract.iter().flat_map(|c| &c.files))
    {
        let mut inspect = || -> Result<()> {
            ensure!(
                storage::relative(rel)? == *rel && names.insert(rel.to_lowercase()),
                "ambiguous locked path"
            );
            let target = storage::check_path(&p.root, rel)?;
            let object = evidence::object(&home, expected)?;
            let external = from
                .map(|src| src.locate(rel, expected))
                .transpose()?
                .flatten()
                .filter(|path| exact(path, expected).unwrap_or(false));
            let public = backup::is_public(rel);
            if public {
                a.public_files += 1;
                if external.is_some() {
                    if let Some(n) = &mut a.backup_matches {
                        *n += 1;
                    }
                }
            } else if !rel.to_lowercase().starts_with("holdout/") {
                a.blockers.push(tf!(
                    "Review excluded private or generated path {rel}",
                    "请核对无法发送的私密或生成路径 {rel}"
                ));
            }
            let current = if target.try_exists()? {
                ensure!(target.is_file(), "expected an ordinary file");
                Some(lock::hash_file(&target)?)
            } else {
                None
            };
            if current.as_ref() != Some(expected) {
                let source = if exact(&object, expected)? {
                    Some(object)
                } else {
                    external
                };
                a.damage.push(evidence::Damage {
                    path: rel.clone(),
                    expected: expected.clone(),
                    current,
                    source,
                    restored: false,
                });
            } else if public && rel.rsplit('/').next() == Some(steady::RUN_FILE) {
                inspect_run(a, rel, &target)?;
            }
            Ok(())
        };
        if let Err(e) = inspect() {
            a.blockers.push(format!("{rel} · {e:#}"));
        }
    }
    if !a.damage.is_empty() {
        a.blockers.push(t!("Recover only matching bytes with veriport recover --dry-run, then check the entire lock",
            "请用 veriport recover --dry-run 核对原件，只恢复哈希匹配的字节，再校验全部锁定文件").into());
    }
    if a.backup_matches.is_some_and(|n| n < a.public_files) {
        a.review.push(
            t!(
                "External backup is incomplete or differs from this lock",
                "外部备份不完整或与当前锁不匹配"
            )
            .into(),
        );
    }
    if !a.references.needs_review.is_empty() {
        a.review.push(t!("Check old reference commands on the new host before recording new runs. Preserve existing captures.",
            "保留原采集结果，新采集前核实旧命令在目标环境的可用性。").into());
    }
}
