//! Source-only checkout with optimistic concurrency. Neither the lock file,
//! reviewer decisions, credentials nor branch administration are replicated.
use super::*;
use crate::{
    attest, branches, checks,
    inputs::{self, Archive, Scope, Selection},
    lock,
};
use std::collections::BTreeSet;

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct WorkingCopy {
    pub milestone: Option<String>,
    pub base: String,
    pub files: Manifest,
    pub patterns: Vec<String>,
    #[serde(default)]
    host: Option<Host>,
}

fn location(root: &Path) -> Result<PathBuf> {
    let route = environment::route(root)?;
    Ok(attest::config_dir().join("workcopies").join(route.project))
}
pub fn workcopy(root: &Path) -> Result<Option<WorkingCopy>> {
    let path = location(root)?.join("base.json");
    if !path.try_exists()? {
        return Ok(None);
    }
    let current: WorkingCopy = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(
        current.host.as_ref() == Some(&destination(root)?),
        "the work copy belongs to another scheduler"
    );
    Ok(Some(current))
}
fn record(root: &Path, host: &Host, mut copy: WorkingCopy) -> Result<WorkingCopy> {
    ensure!(
        destination(root)? == *host,
        "scheduler changed during transfer"
    );
    copy.host = Some(host.clone());
    storage::atomic(
        &location(root)?.join("base.json"),
        &serde_json::to_vec(&copy)?,
    )?;
    Ok(copy)
}

fn describe(p: &Project, milestone: Option<String>) -> Result<(WorkingCopy, Archive)> {
    let candidate = storage::check_path(&p.root, checks::CANDIDATE_FILE)?;
    let commands = candidate
        .try_exists()?
        .then(|| lock::hash_file(&candidate))
        .transpose()?;
    let sources = checks::candidate(&p.root)?.sources;
    let files = attest::candidate_files(&p.root, &sources)?
        .into_iter()
        .collect::<BTreeSet<_>>();
    let sealed = lock::load(p)?;
    for rel in &files {
        inputs::source(rel)?;
        ensure!(
            !sealed.evidence.contains_key(rel)
                && !sealed
                    .contract
                    .as_ref()
                    .is_some_and(|c| c.files.contains_key(rel)),
            "cannot edit a sealed path {rel}"
        );
    }
    let archive = inputs::archive(&[(p, &files, "")])?;
    let home = branches::home(p);
    let opened = branches::mark(&p.root)
        .and_then(|m| branches::load(&home).ok()?.remove(&m.milestone))
        .map(|b| (b.opened_at, b.base));
    let base = lock::hash_bytes(&serde_json::to_vec(&(
        environment::route(&p.root)?,
        commands,
        opened,
        &archive.files,
        &sources,
        attest::contract_hash(p)?,
        inputs::evidence_hash(p)?,
        inputs::evidence_hash(&home)?,
    ))?);
    Ok((
        WorkingCopy {
            milestone,
            base,
            files: archive.files.clone(),
            patterns: sources,
            host: None,
        },
        archive,
    ))
}

pub(super) fn base(p: &Project) -> Result<String> {
    Ok(describe(p, None)?.0.base)
}

pub(crate) fn selection(project: &Project, copy: &WorkingCopy) -> Result<Selection> {
    let mut picked = Selection::default();
    let matches = lock::glob_set(&copy.patterns)?;
    for path in lock::walk(&project.root)? {
        if matches.is_match(&path) {
            inputs::source(&path)?;
            storage::check_path(&project.root, &path)?;
            picked.files.insert(path);
        }
    }
    Ok(picked)
}
fn snapshot(root: &Path, copy: &WorkingCopy) -> Result<Archive> {
    let project = Project {
        root: root.canonicalize()?,
    };
    let pick = selection(&project, copy)?;
    inputs::archive(&[(&project, &pick.files, "")])
}
fn same(a: &Manifest, b: &Manifest) -> bool {
    a.len() == b.len()
        && a.iter().all(|(path, entry)| {
            b.get(path).is_some_and(|other| {
                entry.sha256 == other.sha256
                    && (cfg!(windows) || entry.executable == other.executable)
            })
        })
}
pub(super) fn unchanged(root: &Path, copy: &WorkingCopy) -> Result<bool> {
    Ok(same(&snapshot(root, copy)?.files, &copy.files))
}

pub(super) fn export(dir: &Path, milestone: Option<String>) -> Result<Packet> {
    let _writer = guard(&dir.join("writer.lock"))?;
    ensure!(!agent_running()?, "server agent is editing the project");
    let p = project(milestone.as_deref())?;
    let (copy, archive) = describe(&p, milestone)?;
    ensure!(
        base(&p)? == copy.base,
        "server files changed while preparing checkout"
    );
    Packet::new("ok", copy, archive.bytes)
}

fn changes(before: &Manifest, after: &Manifest) -> BTreeSet<String> {
    before
        .keys()
        .chain(after.keys())
        .filter(|p| before.get(*p) != after.get(*p))
        .cloned()
        .collect()
}

/// A partial transfer must never become a new baseline after a crash.
/// Both archives are deliberately kept for the operator to compare.
pub(super) fn require_complete(history: &Path) -> Result<()> {
    let transfers = history.join("transfers");
    if transfers.try_exists()? {
        for item in fs::read_dir(transfers)? {
            let path = item?.path().join("pending.json");
            ensure!(
                !path.try_exists()?,
                "interrupted source transfer, reconcile the two archives before continuing: {}",
                path.display()
            );
        }
    }
    Ok(())
}

fn publish(
    root: &Path,
    history: &Path,
    before: &Archive,
    after: &Manifest,
    bytes: &[u8],
    delete: bool,
) -> Result<()> {
    ensure!(
        delete || before.files.keys().all(|key| after.contains_key(key)),
        "files deleted; review changes and add --delete to confirm"
    );
    let diff = changes(&before.files, after);
    if diff.is_empty() {
        return Ok(());
    }
    let temp = storage::Scratch::new(&std::env::temp_dir())?;
    inputs::extract(bytes, &temp.0, Some(after))?;
    let unchanged = |rel: &str| -> Result<bool> {
        let path = storage::check_path(root, rel)?;
        Ok(match before.files.get(rel) {
            Some(original) => path.is_file() && lock::hash_file(&path)? == original.sha256,
            None => !path.try_exists()?,
        })
    };
    for rel in &diff {
        inputs::source(rel)?;
        ensure!(
            unchanged(rel)?,
            "concurrent edit of {rel}; both copies retained"
        );
    }
    let transfer = history.join("transfers").join(crate::jobs::new_id()?);
    storage::private_dir(&transfer)?;
    storage::atomic(&transfer.join("before.tar"), &before.bytes)?;
    storage::atomic(&transfer.join("incoming.tar"), bytes)?;
    storage::atomic(
        &transfer.join("pending.json"),
        &serde_json::to_vec(&(&before.files, after))?,
    )?;
    // Recheck each destination immediately before publication. Any unexpected
    // I/O failure leaves both archives and the journal for manual reconciliation.
    for rel in &diff {
        ensure!(
            unchanged(rel)?,
            "concurrent edit of {rel}, inspect {}",
            transfer.display()
        );
        let path = storage::check_path(root, rel)?;
        if let Some(_next) = after.get(rel) {
            storage::atomic(&path, &fs::read(storage::check_path(&temp.0, rel)?)?)?;
            #[cfg(unix)]
            if _next.executable {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
            }
        } else {
            fs::remove_file(path)?;
        }
    }
    fs::rename(
        transfer.join("pending.json"),
        transfer.join("complete.json"),
    )?;
    Ok(())
}

pub fn checkout(root: &Path, milestone: Option<String>, delete: bool) -> Result<WorkingCopy> {
    let host = destination(root)?;
    let dir = location(root)?;
    storage::private_dir(&dir)?;
    let _guard = guard(&dir.join("copy.lock"))?;
    require_complete(&dir)?;
    let old = workcopy(root)?;
    let before = if let Some(copy) = &old {
        ensure!(
            copy.milestone == milestone,
            "use a separate local directory for another branch"
        );
        let before = snapshot(root, copy)?;
        ensure!(
            same(&before.files, &copy.files),
            "local changes conflict with checkout, files retained"
        );
        before
    } else {
        ensure!(
            fs::read_dir(root)?.next().is_none(),
            "first checkout requires an empty directory"
        );
        Archive::default()
    };
    let response = remote(
        &host,
        Action::Checkout {
            milestone: milestone.clone(),
        },
        Vec::new(),
    )?;
    let copy: WorkingCopy = serde_json::from_value(response.header.data)?;
    ensure!(
        copy.milestone == milestone && copy.host.is_none(),
        "unexpected scheduler reply"
    );
    let declared = lock::glob_set(&copy.patterns)?;
    for rel in copy.files.keys() {
        inputs::source(rel)?;
        ensure!(declared.is_match(rel), "undeclared source {rel}");
    }
    ensure!(
        destination(root)? == host,
        "scheduler changed during checkout"
    );
    publish(root, &dir, &before, &copy.files, &response.bytes, delete)?;
    ensure!(
        same(&snapshot(root, &copy)?.files, &copy.files),
        "local changes detected at checkout"
    );
    record(root, &host, copy)
}

pub fn push(root: &Path, delete: bool) -> Result<WorkingCopy> {
    let host = destination(root)?;
    let dir = location(root)?;
    storage::private_dir(&dir)?;
    let _guard = guard(&dir.join("copy.lock"))?;
    require_complete(&dir)?;
    let copy = workcopy(root)?.context("run hosted checkout first")?;
    let outgoing = snapshot(root, &copy)?;
    let route = environment::route(root)?;
    route.require(Scope::Sources.role(), &host, outgoing.files.keys())?;
    ensure!(
        delete || copy.files.keys().all(|k| outgoing.files.contains_key(k)),
        "review removed paths and add --delete"
    );
    let response = remote(
        &host,
        Action::Push {
            base: copy.base,
            milestone: copy.milestone.clone(),
            files: outgoing.files.clone(),
            delete,
        },
        outgoing.bytes,
    )?;
    let updated: WorkingCopy = serde_json::from_value(response.header.data)?;
    ensure!(
        updated.milestone == copy.milestone && same(&updated.files, &outgoing.files),
        "inconsistent server receipt"
    );
    record(root, &host, updated)
}

pub(super) fn import(
    dir: &Path,
    base_id: &str,
    milestone: Option<String>,
    mut files: Manifest,
    delete: bool,
    bytes: &[u8],
) -> Result<Packet> {
    let _writer = guard(&dir.join("writer.lock"))?;
    ensure!(!agent_running()?, "server agent is editing the project");
    let p = project(milestone.as_deref())?;
    let home = branches::home(&p);
    let _registry = home.exclusive("branches")?;
    let _lock = p.exclusive("lock")?;
    let (before, archive) = describe(&p, milestone.clone())?;
    let key = lock::hash_bytes(&serde_json::to_vec(&(
        base_id,
        &milestone,
        &files,
        delete,
        lock::hash_bytes(bytes),
    ))?);
    let receipt = dir.join("receipts").join(key);
    if receipt.try_exists()? {
        let saved: WorkingCopy = serde_json::from_slice(&fs::read(&receipt)?)?;
        ensure!(saved.base == before.base, "server changed since this push");
        return Packet::ok(saved);
    }
    if base_id != before.base {
        let different = changes(&before.files, &files);
        bail!(
            "server baseline changed, both copies retained; differing paths: {}",
            different
                .iter()
                .take(24)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
    let declared = lock::glob_set(&before.patterns)?;
    let locked = lock::load(&p)?;
    let rules = p.guard()?.lock;
    let protected = lock::glob_set(&[rules.evidence, rules.contract].concat())?;
    for path in files.keys() {
        inputs::source(path)?;
        ensure!(
            declared.is_match(path)
                && !protected.is_match(path)
                && !locked.evidence.contains_key(path),
            "unexpected or protected source {path}"
        );
    }
    // Restore executable bits preserved by Unix but missing on a Windows copy.
    let temp = storage::Scratch::new(&std::env::temp_dir())?;
    inputs::extract(bytes, &temp.0, Some(&files))?;
    let executable = lock::glob_set(&checks::candidate(&p.root)?.executable)?;
    for (rel, info) in &mut files {
        if executable.is_match(rel) || before.files.get(rel).is_some_and(|old| old.executable) {
            info.executable = true;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(
                    storage::check_path(&temp.0, rel)?,
                    fs::Permissions::from_mode(0o700),
                )?;
            }
        }
    }
    let staged = Project {
        root: temp.0.clone(),
    };
    let next = inputs::archive(&[(&staged, &files.keys().cloned().collect(), "")])?;
    ensure!(
        next.files == files && base(&p)? == base_id,
        "changed files, review again"
    );
    publish(&p.root, dir, &archive, &files, &next.bytes, delete)?;
    let (updated, _) = describe(&p, milestone)?;
    ensure!(
        updated.files == files,
        "server changed during transfer, inspect transfer journal"
    );
    storage::atomic(&receipt, &serde_json::to_vec(&updated)?)?;
    Packet::ok(updated)
}
