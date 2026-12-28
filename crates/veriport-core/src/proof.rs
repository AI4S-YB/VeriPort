//! Version 2 evaluation provenance. A valid signature establishes identity.
//! Applicability to this checkout and policy is a separate check.
use crate::{
    attest::{self, Attestation, Body, EvaluatorConfig, Trust},
    checks, environment, inputs, lock, storage,
    transport::{self, Packet},
    Project,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub public_evidence: String,
    pub build_inputs: String,
    pub checks: Vec<String>,
    pub platform: String,
    pub policy_version: u32,
    pub holdout_version: String,
    pub restricted_service: bool,
    pub isolation_tested: bool,
    pub dedicated_runner: bool,
}

pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

pub fn build_hash(project: &Project, candidate: &Path) -> Result<String> {
    let spec = checks::candidate(&project.root)?;
    let mut table = BTreeMap::new();
    let exec = lock::glob_set(&spec.executable)?;
    for rel in attest::candidate_files(candidate, &spec.sources)? {
        let path = storage::check_path(candidate, &rel)?;
        let mode = inputs::executable(&path, exec.is_match(&rel));
        table.insert(rel, (lock::hash_file(&path)?, mode));
    }
    for rel in inputs::fixtures(&project.root, &spec)? {
        table.insert(rel.clone(), (lock::hash_file(&project.path(&rel))?, false));
    }
    if project.path(checks::CANDIDATE_FILE).is_file() {
        table.insert(
            checks::CANDIDATE_FILE.into(),
            (
                lock::hash_file(&project.path(checks::CANDIDATE_FILE))?,
                false,
            ),
        );
    }
    Ok(lock::hash_bytes(&serde_json::to_vec(&table)?))
}

pub fn snapshot(
    project: &Project,
    candidate: &Path,
    skip: &BTreeSet<String>,
    include_private: bool,
) -> Result<Snapshot> {
    let locked = lock::load(project)?;
    let cases = checks::load_where(&project.root, |rel| locked.evidence.contains_key(rel))?;
    let ids = cases
        .into_iter()
        .filter(|case| !skip.contains(&case.milestone) && (include_private || !case.is_holdout()))
        .map(|case| case.id)
        .collect();
    Ok(Snapshot {
        public_evidence: inputs::evidence_hash(project)?,
        build_inputs: build_hash(project, candidate)?,
        checks: ids,
        platform: platform(),
        ..Default::default()
    })
}

pub fn strict(config: &EvaluatorConfig) -> bool {
    config.policy_version >= 2
        || !config.holdout_version.is_empty()
        || !config.platform.is_empty()
        || matches!(
            config.sandbox.as_str(),
            "required" | "bwrap" | "sandbox-exec"
        )
}

pub fn validate_config(config: &EvaluatorConfig) -> Result<()> {
    ensure!(
        config.policy_version <= 2,
        "unsupported evaluator policy version"
    );
    ensure!(
        matches!(
            config.sandbox.as_str(),
            "" | "auto" | "none" | "required" | "bwrap" | "sandbox-exec"
        ),
        "unknown evaluator sandbox policy"
    );
    Ok(())
}

/// A new sealed input invalidates prior measurements without invalidating
/// their historical signatures. Legacy policies retain their original rules.
pub fn applicable(project: &Project, body: &Body, trust: Trust) -> Result<()> {
    let config = attest::evaluator_config(project)?;
    validate_config(&config)?;
    ensure!(
        body.evidence_intact,
        "the evaluator reported damaged evidence"
    );
    if body.version < 2 {
        ensure!(
            trust != Trust::Independent || !strict(&config),
            "legacy signature predates the isolation policy"
        );
        return Ok(());
    }
    ensure!(body.version == 2, "unknown attestation format");
    let snap = &body.snapshot;
    ensure!(
        snap.public_evidence == inputs::evidence_hash(project)?,
        "public evidence changed"
    );
    ensure!(
        snap.build_inputs == build_hash(project, &project.root)?,
        "build inputs changed"
    );
    if trust == Trust::Independent {
        ensure!(body.environment.submitted, "unsigned development scope");
        ensure!(
            body.outcome.not_due == 0,
            "only a subset of milestones was evaluated"
        );
        let expected = snapshot(project, &project.root, &BTreeSet::new(), true)?;
        ensure!(snap.checks == expected.checks, "check scope differs");
        if strict(&config) {
            ensure!(
                snap.policy_version == 2 && snap.restricted_service,
                "a restricted evaluator service is required"
            );
            ensure!(
                snap.isolation_tested && body.environment.sandbox == body.outcome.sandbox,
                "isolation not verified"
            );
            if config.sandbox == "none" {
                ensure!(
                    snap.dedicated_runner && body.environment.sandbox == "none",
                    "dedicated service required"
                );
            } else {
                ensure!(
                    !snap.dedicated_runner && body.environment.sandbox == "bwrap",
                    "sandbox policy mismatch"
                );
            }
            ensure!(body.outcome.holdout_skipped == 0, "missing private inputs");
            ensure!(
                !body.outcome.build_ok || body.outcome.cases_run == snap.checks.len(),
                "not all declared cases were evaluated"
            );
            ensure!(
                config.holdout_version.is_empty() || snap.holdout_version == config.holdout_version,
                "holdout version mismatch"
            );
            ensure!(
                config.platform.is_empty() || snap.platform == config.platform,
                "evaluator platform mismatch"
            );
            let target = project.contract()?.performance.platform;
            if matches!(
                target.as_str(),
                "linux-x86_64" | "linux-aarch64" | "windows-x86_64" | "macos-aarch64"
            ) {
                ensure!(snap.platform == target, "contract platform mismatch");
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_package(staged: &Path) -> Result<()> {
    let evidence = Project {
        root: staged.join("evidence"),
    };
    let incoming = lock::load(&evidence)?;
    let contract = incoming
        .contract
        .as_ref()
        .context("missing approved contract in submission")?;
    let mut allowed: BTreeSet<_> = contract
        .files
        .keys()
        .chain(incoming.evidence.keys())
        .map(String::as_str)
        .collect();
    allowed.insert(crate::project::LOCK);
    for entry in [
        crate::project::GUARD,
        crate::project::MILESTONES,
        crate::project::CONTRACT,
        attest::EVALUATOR,
    ] {
        ensure!(
            contract.files.contains_key(entry),
            "missing contract file {entry}"
        );
    }
    for file in &allowed {
        inputs::public(file)?;
    }
    for path in lock::walk(&evidence.root)? {
        ensure!(
            allowed.contains(path.as_str()),
            "unexpected evidence {path}"
        );
    }
    lock::require_intact(&evidence)?;
    let config = attest::evaluator_config(&evidence)?;
    validate_config(&config)?;
    let manifest = checks::load(&evidence.root)?;
    let root = staged.join("candidate");
    let files = attest::candidate_files(&root, &manifest.candidate.sources)?;
    ensure!(
        !files.is_empty() && files == lock::walk(&root)?,
        "undeclared candidate files"
    );
    for file in &files {
        inputs::source(file)?;
    }
    if strict(&config) || std::env::var("VERIPORT_SERVICE").as_deref() == Ok("evaluation") {
        ensure!(
            incoming.evidence.contains_key(checks::CANDIDATE_FILE),
            "candidate definition is not sealed"
        );
        storage::relative(&manifest.candidate.bin)?;
        for case in &manifest.cases {
            ensure!(!case.exposes_answers(), "answers in input directory");
            ensure!(
                case.input.starts_with("tests/fixtures/") || case.input.starts_with("holdout/"),
                "invalid input directory"
            );
            ensure!(
                !manifest
                    .cases
                    .iter()
                    .filter(|other| other.id != case.id)
                    .any(|other| (case.input != other.input
                        && Path::new(&other.input).starts_with(&case.input))
                        || other
                            .references()
                            .any(|r| Path::new(r).starts_with(&case.input))),
                "overlapping inputs or exposed answers"
            );
            storage::relative(&case.input)?;
            for output in &case.outputs {
                storage::relative(&output.path)?;
            }
            for relation in &case.metamorphic {
                storage::relative(&relation.file)?;
            }
            for reference in case.references() {
                ensure!(
                    if case.is_holdout() {
                        reference.starts_with("holdout/")
                    } else {
                        reference.starts_with("tests/oracle/")
                    },
                    "unexpected reference path"
                );
                storage::relative(reference)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn check_holdout(project: &Project, version: &str) -> Result<()> {
    let config = attest::evaluator_config(project)?;
    let cases = checks::load(&project.root)?.cases;
    let has_private = cases.iter().any(|case| case.is_holdout());
    ensure!(
        !has_private || !version.is_empty(),
        "missing evaluator holdout version"
    );
    ensure!(
        config.holdout_version.is_empty() || config.holdout_version == version,
        "evaluator holdout version differs from approved policy"
    );
    for case in cases.iter().filter(|c| c.is_holdout()) {
        let input = storage::check_path(&project.root, &case.input)?;
        ensure!(
            input.is_dir() && !lock::walk(&input)?.is_empty(),
            "holdout input missing for {}",
            case.id
        );
        for path in case.references() {
            ensure!(
                storage::check_path(&project.root, path)?.is_file(),
                "holdout answer missing for {}",
                case.id
            );
        }
    }
    Ok(())
}

/// Worker accepts only one configured evaluation project under its own root.
/// Both the private data version and trusted contract originate on the server.
pub(crate) fn handle(packet: Packet) -> Result<Packet> {
    ensure!(
        std::env::var("VERIPORT_SERVICE").as_deref() == Ok("evaluation"),
        "restricted evaluator service required"
    );
    let name = packet.header.data["project"]
        .as_str()
        .context("missing project id")?;
    ensure!(
        crate::owners::plain(name) && storage::relative(name)? == name && !name.contains('/'),
        "invalid evaluation project"
    );
    let dir = environment::root(
        packet.header.data["workdir"]
            .as_str()
            .context("missing worker directory")?,
    )?;
    let home = storage::check_path(&dir, name)?;
    let pinned = fs::read_to_string(home.join(".trusted-contract"))
        .context("researcher must provision .trusted-contract on the evaluator")?;
    ensure!(
        pinned.trim().len() == 64 && packet.header.data["contract"] == pinned.trim(),
        "the evaluator does not trust this contract"
    );
    let version = fs::read_to_string(home.join(".holdout-version")).unwrap_or_default();
    let slot = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".evaluator.busy"))?;
    slot.lock()?;
    let result = attest::evaluate_restricted(
        &home,
        &packet.bytes,
        &attest::default_key_path(),
        pinned.trim(),
        version.trim(),
    )?;
    Packet::ok(result)
}

pub fn submit(project: &Project, submission: Vec<u8>) -> Result<Attestation> {
    let route = environment::route(&project.root)?;
    let host = route
        .evaluator
        .as_ref()
        .context("select a dedicated evaluation endpoint with env configure --evaluator")?;
    let config = attest::evaluator_config(project)?;
    validate_config(&config)?;
    ensure!(
        config.ssh == host.ssh && !config.public_keys.is_empty(),
        "evaluation host or key not approved in veriport/evaluator.yaml"
    );
    let name = project
        .root
        .file_name()
        .context("project name")?
        .to_string_lossy();
    let target = config.remote.replace("{project}", &name);
    ensure!(
        crate::owners::plain(&target) && !target.contains('/'),
        "v2 requires a project identifier on the evaluator"
    );
    let pick = inputs::selection(project, &inputs::Scope::Evaluation)?;
    ensure!(pick.problems.is_empty(), "{}", pick.problems.join("\n"));
    route.require("evaluation", host, pick.files.iter())?;
    let caps = environment::probe(host, "evaluation")?;
    ensure!(
        caps.service == "evaluation"
            && caps.evaluator_key.as_ref().is_some_and(|key| config
                .public_keys
                .iter()
                .any(|s| s.eq_ignore_ascii_case(key))),
        "untrusted evaluator endpoint"
    );
    ensure!(
        config.platform.is_empty() || config.platform == format!("{}-{}", caps.os, caps.arch),
        "evaluator platform differs from project policy"
    );
    if config.sandbox == "none" {
        ensure!(route.profile.evaluation.sandbox=="none" && caps.dedicated_runner,
            "a site-managed evaluator requires explicit --sandbox none and a verified dedicated runner");
    } else {
        ensure!(
            caps.sandbox == "bwrap" && caps.isolation_tested,
            "restricted evaluation sandbox unavailable"
        );
        ensure!(
            !matches!(
                route.profile.evaluation.sandbox.as_str(),
                "sandbox-exec" | "none"
            ),
            "selected isolation does not match the approved sandbox"
        );
    }
    if config.sandbox == "sandbox-exec" {
        bail!("the approved sandbox is unavailable on this host")
    }
    let current = build_hash(project, &project.root)?;
    let evidence = inputs::evidence_hash(project)?;
    let contract = attest::contract_hash(project)?;
    let response = transport::call(
        host,
        Packet::new(
            "evaluate",
            serde_json::json!({"project":target,"contract":contract,"workdir":host.workdir}),
            submission,
        )?,
    )?;
    let signed: Attestation = serde_json::from_value(response.header.data)?;
    let trust = signed.trust(&config.public_keys)?;
    ensure!(trust == Trust::Independent, "untrusted signature");
    let body = signed.body()?;
    lock::require_intact(project)?;
    ensure!(
        body.contract == contract
            && attest::contract_hash(project)? == contract
            && body.snapshot.public_evidence == evidence
            && body.snapshot.build_inputs == current,
        "result attributed to different inputs"
    );
    applicable(project, &body, trust)?;
    ensure!(
        environment::route(&project.root)?.evaluator.as_ref() == Some(host),
        "evaluator target changed while checking"
    );
    Ok(signed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template;

    fn project(root: &Path) -> Result<Project> {
        template::init(root, "strict evaluation test")?;
        let path = root.join(crate::project::CONTRACT);
        fs::write(
            &path,
            fs::read_to_string(&path)?.replacen("  name: \"\"", "  name: test", 1),
        )?;
        fs::write(
            root.join(crate::project::MILESTONES),
            "milestones:\n  - id: M1\n    title: test\n    oracle: out\n    acceptance: m1\n",
        )?;
        fs::write(
            root.join(attest::EVALUATOR),
            "policy_version: 2\nsandbox: required\nholdout_version: h1\n",
        )?;
        fs::create_dir_all(root.join("src"))?;
        fs::write(root.join("src/main.rs"), "fn main() {}")?;
        let project = Project::discover(root)?;
        lock::approve(&project, "test")?;
        lock::seal(&project)?;
        Ok(project)
    }

    #[test]
    fn independent_scope_is_bound_to_policy_evidence_inputs_and_private_version() -> Result<()> {
        let temp = storage::Scratch::new(&std::env::temp_dir())?;
        let p = project(&temp.0)?;
        let mut body = Body {
            version: 2,
            evidence_intact: true,
            snapshot: snapshot(&p, &p.root, &Default::default(), true)?,
            ..Body::default()
        };
        body.environment.submitted = true;
        body.environment.sandbox = "bwrap".into();
        body.outcome.sandbox = "bwrap".into();
        body.snapshot.policy_version = 2;
        body.snapshot.restricted_service = true;
        body.snapshot.isolation_tested = true;
        body.snapshot.holdout_version = "h1".into();
        applicable(&p, &body, Trust::Independent)?;
        let changes: [fn(&mut Body); 9] = [
            |b| b.version = 1,
            |b| b.snapshot.holdout_version.clear(),
            |b| b.environment.sandbox = "none".into(),
            |b| b.outcome.holdout_skipped = 1,
            |b| b.snapshot.restricted_service = false,
            |b| b.snapshot.checks.push("alien".into()),
            |b| b.snapshot.isolation_tested = false,
            |b| b.outcome.not_due = 1,
            |b| b.snapshot.build_inputs.clear(),
        ];
        for change in changes {
            let mut other = body.clone();
            change(&mut other);
            assert!(applicable(&p, &other, Trust::Independent).is_err());
        }
        fs::create_dir_all(p.path("tests/fixtures/m1"))?;
        fs::write(p.path("tests/fixtures/m1/new"), b"extra")?;
        lock::seal(&p)?;
        assert!(applicable(&p, &body, Trust::Independent).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sandbox_hides_sibling_private_files_and_other_cases() -> Result<()> {
        if crate::sandbox::detect("auto")? != crate::sandbox::Sandbox::Bubblewrap {
            return Ok(());
        }
        let temp = storage::Scratch::new(&std::env::temp_dir())?;
        let root = &temp.0;
        for name in ["candidate", "input", "out", "private", "other"] {
            fs::create_dir(root.join(name))?;
        }
        for name in ["private/key", "input/file", "other/answer"] {
            fs::write(root.join(name), b"sentinel")?;
        }
        let script=format!("test -f {0}/input/file && test ! -w {0}/input && test ! -e {0}/private/key && test ! -e {0}/other/answer && test -z \"$VERIPORT_HOME\" && test ! -w {0}/candidate",crate::eval::sh_quote(root));
        crate::isolation::probe()?;
        let mut command = crate::isolation::evaluation(
            &root.join("candidate"),
            &root.join("out"),
            Some(&root.join("input")),
            &script,
            false,
            false,
        )?;
        ensure!(command.status()?.success(), "isolation check failed");
        Ok(())
    }
}
