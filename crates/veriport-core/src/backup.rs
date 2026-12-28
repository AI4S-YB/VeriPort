//! Portable, public evidence only. An export is never a replacement lock.
//! Resolve every object against the *project's* digest, including legacy
//! directory backups that have no manifest of their own.
use crate::{evidence, inputs, lock, project, storage, Project};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const INDEX: &str = "veriport-evidence.json";

#[derive(Serialize, Deserialize)]
struct Index {
    version: u32,
    lock_sha256: String,
    files: BTreeMap<String, String>,
}

pub(crate) struct Source {
    root: PathBuf,
    index: Option<Index>,
}

impl Source {
    pub(crate) fn open(base: &Path) -> Result<Self> {
        ensure!(
            base.is_dir() && !base.is_symlink(),
            "expected a backup directory"
        );
        let root = base.canonicalize()?;
        let path = storage::check_path(&root, INDEX)?;
        let index = if path.try_exists()? {
            let index: Index = serde_json::from_slice(&fs::read(path)?)
                .context("damaged evidence backup index")?;
            ensure!(index.version == 1, "unsupported evidence backup version");
            Some(index)
        } else {
            None
        };
        Ok(Self { root, index })
    }

    pub(crate) fn locate(&self, rel: &str, hash: &str) -> Result<Option<PathBuf>> {
        match &self.index {
            Some(index) if index.files.get(rel).is_some_and(|s| s == hash) => {
                inputs::public(rel)?;
                Ok(Some(evidence::object(&self.root, hash)?))
            }
            Some(_) => Ok(None),
            None => Ok(Some(storage::check_path(&self.root, rel)?)),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Export {
    pub directory: PathBuf,
    pub lock_sha256: String,
    pub files: usize,
    pub excluded: usize,
    pub distinct_objects: usize,
}

pub(crate) fn is_public(rel: &str) -> bool {
    rel != project::LOCK && inputs::public(rel).is_ok()
}

fn destination(project: &Project, to: &Path) -> Result<PathBuf> {
    let name = to
        .file_name()
        .and_then(|s| s.to_str())
        .context("name a new backup directory")?;
    ensure!(storage::relative(name)? == name, "invalid backup name");
    let parent = to
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // Check the destination before creating *any* files. Resolve '..' and
    // Windows junctions before comparing with the actual checkout.
    let canonical = parent
        .canonicalize()
        .context("backup parent directory must already exist")?;
    ensure!(
        canonical.is_dir()
            && !parent.is_symlink()
            && !canonical.starts_with(project.root.canonicalize()?)
            && Project::find_root(&canonical).is_none(),
        "use a new backup directory outside all project trees"
    );
    let dest = storage::check_path(&canonical, name)?;
    ensure!(!dest.try_exists()?, "backup destination already exists");
    Ok(dest)
}

pub fn export(project: &Project, to: &Path) -> Result<Export> {
    let dest = destination(project, to)?;
    let path = storage::check_path(&project.root, project::LOCK)?;
    let original = fs::read(&path).context("a valid project lock is required")?;
    let locked = lock::decode(&original)?;
    ensure!(
        locked.version == 1 && locked.contract.is_some(),
        "expected an approved v1 lock"
    );
    let mut index = Index {
        version: 1,
        lock_sha256: lock::hash_bytes(&original),
        files: BTreeMap::new(),
    };
    let mut excluded = 0;
    let scratch = storage::Scratch::new(dest.parent().context("missing parent")?)?;
    for (rel, hash) in locked
        .evidence
        .iter()
        .chain(locked.contract.iter().flat_map(|c| &c.files))
    {
        let file = storage::check_path(&project.root, rel)?;
        if !is_public(rel) {
            excluded += 1;
            continue;
        }
        ensure!(
            file.is_file() && lock::hash_file(&file)? == *hash,
            "{rel} is missing or changed, run veriport recover --dry-run"
        );
        evidence::put(&scratch.0, &file, hash)?;
        let object = evidence::object(&scratch.0, hash)?;
        let mut header = Vec::new();
        fs::File::open(&object)?
            .take(1024)
            .read_to_end(&mut header)?;
        ensure!(
            !header.windows(11).any(|w| w == b"PRIVATE KEY") || !header.starts_with(b"-----BEGIN"),
            "private key in public file {rel}"
        );
        index.files.insert(rel.clone(), hash.clone());
    }
    ensure!(!index.files.is_empty(), "no locked public files");
    for (rel, hash) in &index.files {
        ensure!(
            lock::hash_file(&storage::check_path(&project.root, rel)?)? == *hash,
            "file changed during backup: {rel}"
        );
    }
    storage::atomic(&scratch.0.join(INDEX), &serde_json::to_vec_pretty(&index)?)?;
    ensure!(fs::read(path)? == original, "lock changed during backup");
    ensure!(
        !dest.try_exists()?,
        "backup destination appeared during export"
    );
    fs::rename(&scratch.0, &dest)?;
    #[cfg(unix)]
    fs::File::open(dest.parent().unwrap())?.sync_all()?;
    Ok(Export {
        directory: dest,
        lock_sha256: index.lock_sha256,
        files: index.files.len(),
        excluded,
        distinct_objects: index
            .files
            .values()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
    })
}
