//! Selection, review and materialization use exactly the same path rules.
//! A snapshot is deterministic, even when tar is written on Windows.
use crate::{
    attest, bench, checks, crosscheck, environment, lock, project, storage, transport::MAX_BYTES,
    Project,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

pub const MAX_FILES: usize = 50000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub sha256: String,
    pub bytes: u64,
    pub executable: bool,
}

pub type Manifest = BTreeMap<String, Entry>;

#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub files: BTreeSet<String>,
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    #[default]
    Development,
    Build,
    Test,
    Eval,
    Evaluation,
    Capture(String),
    Crosscheck,
    DryRun,
    Bench,
    Sources,
    Validate(Vec<String>),
}
impl Scope {
    pub fn role(&self) -> &'static str {
        match self {
            Self::Evaluation => "evaluation",
            Self::Sources => "hosted",
            _ => "development",
        }
    }
}

pub(crate) fn public(rel: &str) -> Result<()> {
    ensure!(storage::relative(rel)? == rel, "non-canonical path {rel}");
    let lower = rel.to_lowercase();
    for part in lower.split('/') {
        ensure!(
            !matches!(
                part,
                ".git"
                    | "target"
                    | "holdout"
                    | ".ssh"
                    | ".aws"
                    | ".codex"
                    | ".claude"
                    | ".pi"
                    | "node_modules"
                    | ".veriport-runs"
                    | "validation"
                    | "decisions"
                    | "references"
                    | "credentials"
                    | "credentials.toml"
                    | ".netrc"
                    | "id_rsa"
                    | "id_ed25519"
                    | "id_ecdsa"
                    | "id_dsa"
                    | "evaluator.key"
                    | "environments.yaml"
            ) && !part.starts_with(".env")
                && !part.ends_with(".busy")
                && !part.ends_with(".pem")
                && !part.ends_with(".key")
                && !part.ends_with(".p12")
                && !part.ends_with(".pfx"),
            "private or generated input may not be transmitted: {rel}"
        );
    }
    ensure!(
        !lower.starts_with("veriport/")
            || [
                project::LOCK,
                project::CONTRACT,
                project::MILESTONES,
                project::GUARD,
                attest::EVALUATOR,
                crate::worth::FILE
            ]
            .contains(&rel),
        "project state is not a public input: {rel}"
    );
    Ok(())
}

pub(crate) fn source(rel: &str) -> Result<()> {
    public(rel)?;
    ensure!(
        ![
            "veriport/",
            "tests/acceptance/",
            "tests/oracle/",
            "tests/fixtures/",
            "benchmarks/runs/",
            "tests/regression/"
        ]
        .iter()
        .any(|s| rel.to_lowercase().starts_with(s)),
        "not a source file: {rel}"
    );
    Ok(())
}

fn path_from(base: &str, rel: &str) -> Result<String> {
    let mut parts: Vec<_> = base.split('/').filter(|s| !s.is_empty()).collect();
    ensure!(
        !rel.starts_with(['/', '\\']) && !rel.contains('\\'),
        "non-portable Cargo path {rel}"
    );
    for part in rel.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                ensure!(
                    parts.pop().is_some(),
                    "Cargo path leaves the project: {rel}"
                )
            }
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

fn check_cargo(root: &Path, files: &BTreeSet<String>, all: &[String]) -> Result<Vec<String>> {
    let mut issues = BTreeSet::new();
    let mut require = |path: String| {
        if !files.contains(&path) {
            issues.insert(format!("missing build input: {path}"));
        }
    };
    if root.join("Cargo.toml").is_file() {
        require("Cargo.toml".into());
    }
    for file in files
        .iter()
        .filter(|s| s.as_str() == "Cargo.toml" || s.ends_with("/Cargo.toml"))
    {
        let base = file.rsplit_once('/').map(|p| p.0).unwrap_or("");
        let doc = fs::read_to_string(storage::check_path(root, file)?)?
            .parse::<toml::Value>()
            .with_context(|| format!("invalid {file}"))?;
        let get = |key: &str| doc.get(key).and_then(|v| v.as_array());
        let mut need = |s: &str| -> Result<()> {
            require(path_from(base, s)?);
            Ok(())
        };
        if let Some(s) = doc
            .get("lib")
            .and_then(|v| v.get("path"))
            .and_then(|v| v.as_str())
        {
            need(s)?;
        }
        for kind in ["bin", "test", "example", "bench"] {
            for item in get(kind).into_iter().flatten() {
                if let Some(s) = item.get("path").and_then(|v| v.as_str()) {
                    need(s)?
                }
            }
        }
        let pkg = doc.get("package");
        if let Some(v) = pkg.and_then(|p| p.get("build")).and_then(|v| v.as_str()) {
            need(v)?
        }
        for conventional in ["build.rs", "Cargo.lock", "src/main.rs", "src/lib.rs"] {
            if conventional == "build.rs"
                && pkg.and_then(|p| p.get("build")).and_then(|v| v.as_bool()) == Some(false)
            {
                continue;
            }
            if root.join(path_from(base, conventional)?).is_file() {
                need(conventional)?;
            }
        }
        for f in all {
            let path = if base.is_empty() {
                f.as_str()
            } else if let Some(path) = f.strip_prefix(&format!("{base}/")) {
                path
            } else {
                continue;
            };
            if let Some(name) = path.strip_prefix("tests/") {
                if pkg.is_some()
                    && pkg
                        .and_then(|p| p.get("autotests"))
                        .and_then(|v| v.as_bool())
                        != Some(false)
                    && (name.ends_with(".rs") && !name.contains('/')
                        || name.ends_with("/main.rs") && name.matches('/').count() == 1)
                {
                    need(path)?;
                }
            }
        }
        fn deps(value: &toml::Value, inside: bool, collect: &mut Vec<String>) {
            if let Some(table) = value.as_table() {
                if inside {
                    if let Some(p) = value.get("path").and_then(|s| s.as_str()) {
                        collect.push(p.to_owned());
                    }
                }
                for (name, v) in table {
                    deps(
                        v,
                        inside
                            || matches!(
                                name.as_str(),
                                "dependencies"
                                    | "dev-dependencies"
                                    | "build-dependencies"
                                    | "patch"
                                    | "replace"
                            ),
                        collect,
                    );
                }
            }
        }
        let mut paths = Vec::new();
        deps(&doc, false, &mut paths);
        for path in paths {
            need(&format!("{path}/Cargo.toml"))?;
        }
        for path in doc
            .get("workspace")
            .and_then(|w| w.get("members"))
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
        {
            let pattern = path_from(base, &format!("{path}/Cargo.toml"))?;
            let glob = globset::GlobBuilder::new(&pattern)
                .literal_separator(true)
                .build()?
                .compile_matcher();
            let mut found = false;
            for f in all.iter().filter(|f| glob.is_match(f)) {
                require(f.to_owned());
                found = true;
            }
            if !found {
                require(pattern);
            }
        }
    }
    Ok(issues.into_iter().collect())
}

pub fn audit_sources(root: &Path) -> Result<Selection> {
    let spec = checks::candidate(root)?;
    let all = lock::walk(root)?;
    let matches = lock::glob_set(&spec.sources)?;
    let mut pick = Selection::default();
    for rel in all.iter().filter(|f| matches.is_match(f)) {
        source(rel)?;
        storage::check_path(root, rel)?;
        pick.files.insert(rel.to_owned());
    }
    for pattern in spec.build_inputs.iter().chain(&spec.executable) {
        let glob = globset::Glob::new(pattern)?.compile_matcher();
        if !pick.files.iter().any(|f| glob.is_match(f)) {
            pick.problems
                .push(format!("missing declared input: {pattern}"));
        }
    }
    pick.problems.extend(check_cargo(root, &pick.files, &all)?);
    Ok(pick)
}

pub(crate) fn fixtures(root: &Path, spec: &checks::Candidate) -> Result<BTreeSet<String>> {
    let mut inputs = BTreeSet::new();
    for rel in &spec.unit_fixtures {
        ensure!(
            rel.starts_with("tests/fixtures/"),
            "expected a public fixture under tests/fixtures/: {rel}"
        );
        inputs.extend(tree(root, rel)?);
    }
    Ok(inputs)
}

pub(crate) fn tree(root: &Path, rel: &str) -> Result<BTreeSet<String>> {
    public(rel)?;
    let path = storage::check_path(root, rel)?;
    ensure!(path.try_exists()?, "missing input {rel}");
    let mut out = BTreeSet::new();
    fn add(root: &Path, path: &Path, out: &mut BTreeSet<String>) -> Result<()> {
        let rel = path
            .strip_prefix(root)?
            .to_str()
            .context("non-UTF-8 input path")?
            .replace('\\', "/");
        public(&rel)?;
        storage::check_path(root, &rel)?;
        if path.is_dir() {
            for item in fs::read_dir(path)? {
                add(root, &item?.path(), out)?;
            }
        } else {
            ensure!(path.is_file(), "expected ordinary file {rel}");
            out.insert(rel);
        }
        Ok(())
    }
    add(root, &path, &mut out)?;
    Ok(out)
}

/// Only the committed portion of acceptance evidence participates in a
/// development evaluation. Newly added draft lists are used by dry-run only.
pub fn selection(project: &Project, scope: &Scope) -> Result<Selection> {
    if scope == &Scope::Sources {
        if let Some(copy) = crate::hosted::workcopy(&project.root)? {
            return crate::hosted::selection(project, &copy);
        }
    }
    let root = &project.root;
    let mut pick = if matches!(
        scope,
        Scope::Capture(_) | Scope::DryRun | Scope::Validate(_)
    ) {
        Selection::default()
    } else {
        audit_sources(root)?
    };
    if scope == &Scope::Sources {
        return Ok(pick);
    }
    if !matches!(
        scope,
        Scope::Capture(_) | Scope::DryRun | Scope::Validate(_)
    ) {
        if project.path(checks::CANDIDATE_FILE).is_file() {
            pick.files.insert(checks::CANDIDATE_FILE.into());
        }
        if scope != &Scope::Build {
            pick.files
                .extend(fixtures(root, &checks::candidate(root)?)?);
        }
    }
    if matches!(
        scope,
        Scope::Development | Scope::Eval | Scope::Evaluation | Scope::Crosscheck | Scope::Bench
    ) {
        let locked = lock::load(project)?;
        if let Some(contract) = &locked.contract {
            pick.files.extend(contract.files.keys().cloned());
        }
        if project.path(project::LOCK).is_file() {
            pick.files.insert(project::LOCK.into());
        }
        if matches!(
            scope,
            Scope::Development | Scope::Eval | Scope::Evaluation | Scope::Crosscheck
        ) {
            pick.files.extend(
                locked
                    .evidence
                    .keys()
                    .filter(|s| !s.to_lowercase().starts_with("holdout/"))
                    .cloned(),
            );
        }
    }
    match scope {
        Scope::Capture(rel) => {
            ensure!(
                rel.starts_with("tests/fixtures/"),
                "remote captures require a public tests/fixtures/ input"
            );
            pick.files.extend(tree(root, rel)?);
        }
        Scope::Validate(inputs) => {
            for rel in inputs {
                pick.files.extend(tree(root, rel)?);
            }
        }
        Scope::DryRun => {
            for probe in crosscheck::load(root)? {
                pick.files.extend(tree(root, &probe.input)?);
            }
            pick.files.extend(tree(root, crosscheck::PROBES_DIR)?);
        }
        Scope::Bench => {
            for b in bench::load(root)? {
                pick.files.extend(tree(root, &b.input)?);
                for expect in &b.expect {
                    if !expect.oracle.is_empty() {
                        pick.files.insert(expect.oracle.clone());
                    }
                }
            }
            pick.files.extend(tree(root, bench::BENCH_DIR)?);
        }
        _ => {}
    }
    for file in &pick.files {
        public(file)?;
    }
    Ok(pick)
}

pub fn public_lock(project: &Project) -> Result<lock::LockFile> {
    let mut locked = lock::load(project)?;
    locked
        .evidence
        .retain(|s, _| !s.to_lowercase().starts_with("holdout/"));
    for paths in locked.milestones.values_mut() {
        paths.retain(|s| locked.evidence.contains_key(s));
    }
    Ok(locked)
}
pub fn evidence_hash(project: &Project) -> Result<String> {
    Ok(lock::hash_bytes(&serde_json::to_vec(
        &public_lock(project)?.evidence,
    )?))
}

fn content(project: &Project, rel: &str) -> Result<Vec<u8>> {
    let path = storage::check_path(&project.root, rel)?;
    ensure!(path.is_file(), "missing ordinary file {rel}");
    if rel == project::LOCK {
        return Ok(serde_json::to_vec(&public_lock(project)?)?);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_BYTES, "file too large: {rel}");
    if bytes.windows(11).take(1024).any(|s| s == b"PRIVATE KEY") && bytes.starts_with(b"-----BEGIN")
    {
        bail!("private key file is not a public input: {rel}");
    }
    Ok(bytes)
}

pub(crate) fn executable(path: &Path, declared: bool) -> bool {
    if declared {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

#[derive(Default)]
pub(crate) struct Archive {
    pub files: Manifest,
    pub bytes: Vec<u8>,
}
fn add(tar: &mut tar::Builder<Vec<u8>>, name: &str, exec: bool, bytes: &[u8]) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_mode(if exec { 0o755 } else { 0o644 });
    header.set_size(bytes.len() as u64);
    header.set_cksum();
    tar.append_data(&mut header, name, Cursor::new(bytes))?;
    Ok(())
}

fn check_name(seen: &mut BTreeMap<String, String>, rel: &str) -> Result<()> {
    ensure!(
        storage::relative(rel)? == rel && rel.len() <= 1024,
        "invalid path {rel}"
    );
    for prefix in rel.match_indices('/').map(|(i, _)| &rel[..i]).chain([rel]) {
        let old = seen
            .entry(prefix.to_lowercase())
            .or_insert_with(|| prefix.to_owned());
        ensure!(old == prefix, "case-insensitive collision: {old}, {prefix}");
    }
    Ok(())
}

pub(crate) fn archive(groups: &[(&Project, &BTreeSet<String>, &str)]) -> Result<Archive> {
    let mut table = Manifest::new();
    let mut seen = BTreeMap::new();
    let mut builder = tar::Builder::new(Vec::new());
    let mut total = 0;
    for (project, paths, prefix) in groups {
        let exec = lock::glob_set(&checks::candidate(&project.root)?.executable)?;
        for rel in *paths {
            public(rel)?;
            let name = format!("{prefix}{rel}");
            check_name(&mut seen, &name)?;
            let bytes = content(project, rel)?;
            let executable = executable(&project.path(rel), exec.is_match(rel));
            total += bytes.len();
            ensure!(
                total <= MAX_BYTES && table.len() < MAX_FILES,
                "snapshot too large, reduce input scope"
            );
            let entry = Entry {
                sha256: lock::hash_bytes(&bytes),
                bytes: bytes.len() as u64,
                executable,
            };
            ensure!(
                table.insert(name.clone(), entry).is_none(),
                "duplicate {name}"
            );
            add(&mut builder, &name, executable, &bytes)?;
        }
    }
    let bytes = builder.into_inner()?;
    ensure!(bytes.len() <= MAX_BYTES, "snapshot exceeds 256 MiB");
    Ok(Archive {
        files: table,
        bytes,
    })
}

/// Unpack into an empty application-created directory. Do not honor archive
/// ownership, links, special modes or file times. Validate all transmitted bytes.
pub(crate) fn extract(bytes: &[u8], dir: &Path, expected: Option<&Manifest>) -> Result<Manifest> {
    ensure!(bytes.len() <= MAX_BYTES, "archive too large");
    storage::private_dir(dir)?;
    ensure!(
        fs::read_dir(dir)?.next().is_none(),
        "destination must be empty"
    );
    let mut archive = tar::Archive::new(Cursor::new(bytes));
    let mut seen = BTreeMap::new();
    let mut result = Manifest::new();
    let mut names = BTreeSet::new();
    let mut total = 0u64;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        ensure!(
            kind.is_dir() || kind.is_file(),
            "unsupported archive entry type"
        );
        let raw = entry.path_bytes();
        let rel = std::str::from_utf8(&raw)?.trim_end_matches('/').to_owned();
        check_name(&mut seen, &rel)?;
        ensure!(
            names.len() < MAX_FILES && names.insert(rel.clone()),
            "duplicate file or entry limit exceeded: {rel}"
        );
        let dest = storage::check_path(dir, &rel)?;
        if kind.is_dir() {
            ensure!(expected.is_none(), "unexpected directory");
            storage::private_dir(&dest)?;
            continue;
        }
        ensure!(
            expected.is_none_or(|m| m.contains_key(&rel)),
            "unexpected file: {rel}"
        );
        total = total.checked_add(entry.size()).context("size overflow")?;
        ensure!(total <= MAX_BYTES as u64, "archive too large");
        let exec = entry.header().mode()? & 0o111 != 0;
        storage::private_dir(dest.parent().context("missing parent")?)?;
        let mut out = storage::private_new(&dest)?;
        ensure!(
            std::io::copy(&mut entry, &mut out)? == entry.size(),
            "truncated input {rel}"
        );
        #[cfg(unix)]
        if exec {
            use std::os::unix::fs::PermissionsExt;
            out.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
        drop(out);
        let info = Entry {
            bytes: entry.size(),
            executable: exec,
            sha256: lock::hash_file(&dest)?,
        };
        ensure!(
            expected.is_none_or(|m| m.get(&rel) == Some(&info)),
            "file digest mismatch: {rel}"
        );
        result.insert(rel, info);
    }
    ensure!(expected.is_none_or(|m| m == &result), "incomplete archive");
    Ok(result)
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Preview {
    #[serde(default)]
    pub removed: Vec<String>,
    pub role: String,
    pub host: environment::Host,
    pub project: String,
    pub scope: Scope,
    pub files: Manifest,
    pub bytes: u64,
    pub excluded: Vec<String>,
    pub pending: Vec<String>,
    pub problems: Vec<String>,
    pub review: String,
}

pub fn preview(project: &Project, scope: Scope) -> Result<Preview> {
    let route = environment::route(&project.root)?;
    let role = scope.role().to_owned();
    let host = match scope {
        Scope::Evaluation => route.evaluator.clone(),
        Scope::Sources => route.scheduler.clone(),
        _ => route.development()?.cloned(),
    }
    .context("no remote destination for this operation")?;
    let pick = selection(project, &scope)?;
    let files = archive(&[(project, &pick.files, "")])?.files;
    let pending = route.unapproved(&role, &host, files.keys())?;
    let bytes = files.values().map(|s| s.bytes).sum();
    let excluded = [
        ".git/",
        "target/",
        "holdout/",
        "validation/",
        "decisions/",
        "credentials",
        "agent history",
        "undeclared files",
    ]
    .map(str::to_owned)
    .to_vec();
    let removed = if scope == Scope::Sources {
        crate::hosted::workcopy(&project.root)?
            .map(|copy| {
                copy.files
                    .into_keys()
                    .filter(|key| !files.contains_key(key))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let review = lock::hash_bytes(&serde_json::to_vec(&(
        &removed,
        &route.project,
        &role,
        &host,
        &scope,
        &files,
    ))?);
    Ok(Preview {
        removed,
        project: route.project,
        role,
        host,
        scope,
        files,
        bytes,
        excluded,
        pending,
        problems: pick.problems,
        review,
    })
}

pub fn authorize(project: &Project, scope: Scope, review: &str) -> Result<Preview> {
    let preview = preview(project, scope)?;
    ensure!(
        preview.review == review,
        "destination or inputs changed since preview"
    );
    ensure!(
        preview.problems.is_empty(),
        "{}",
        preview.problems.join("\n")
    );
    environment::grant(
        &project.root,
        &preview.role,
        &preview.host,
        preview.files.keys().cloned().collect(),
    )?;
    Ok(preview)
}
