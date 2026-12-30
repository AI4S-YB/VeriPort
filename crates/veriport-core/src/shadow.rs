//! 对照实现的工作副本：同一份契约、规格和验收证据，没有实现代码。
//!
//! 交叉检验需要第二份独立写成的实现。它的作者（最好是另一个模型）在副本里工作，
//! 看不到第一份实现的代码；验收证据后来有增补时，再运行一次把增补同步过去。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::project::{Project, LOCK};
use crate::{attest, checks, lock};

pub const MARK: &str = "veriport/shadow.json";

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Mark {
    /// 原项目的目录。
    of: String,
    created_at: String,
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// 这次是新建副本，还是同步已有的副本。
    pub created: bool,
    /// 复制或更新的文件数。
    pub copied: usize,
    /// 新建时没有带过去的实现文件数。
    pub left_out: usize,
    /// Unpublished evidence is intentionally absent even on the first copy.
    pub unsealed: usize,
}

/// 属于“这一份实现的工作成果”的东西，不带进副本。
fn private(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    rel.starts_with("target/")
        || rel.starts_with(".git/")
        || rel.starts_with("validation/attestations/")
        || rel.starts_with("validation/crosscheck/")
        || rel.starts_with(crate::inquiry::DIR)
        || (rel.starts_with("validation/findings/") && name.starts_with('F'))
        || rel.starts_with("tests/regression/xc-")
        || matches!(rel, "validation/REPORT.md" | "veriport/events.jsonl" | "veriport/.actor" | crate::branches::FILE | crate::effort::FILE | MARK)
        || rel.ends_with(".busy")
}

/// Platform-local Python environments can contain non-portable symlinks and
/// large dependency trees. A similarly named source folder must still travel.
pub(crate) fn is_venv(dir: &Path) -> bool {
    dir.file_name().and_then(|s| s.to_str()).is_some_and(|s| s == ".venv" || s.starts_with(".venv-"))
        && dir.join("pyvenv.cfg").is_file()
}

pub(crate) fn files(root: &Path) -> Result<Vec<String>> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in fs::read_dir(dir).with_context(|| tf!("Cannot read {}", "无法读取 {}", dir.display()))? {
            let path = entry?.path();
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            if fs::symlink_metadata(&path)?.file_type().is_symlink() { continue; }
            if path.is_dir() {
                if !matches!(rel.as_str(), "target" | ".git") && !(dir == root && is_venv(&path)) {
                    visit(root, &path, out)?;
                }
            } else {
                out.push(rel);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

pub(crate) fn copy(from: &Path, to: &Path, rel: &str) -> Result<bool> {
    let (source, target) = (from.join(rel), to.join(rel));
    if target.is_file() && lock::hash_file(&source)? == lock::hash_file(&target)? {
        return Ok(false);
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(&source, &target).with_context(|| tf!("Cannot copy {rel}", "无法复制 {rel}"))?;
    Ok(true)
}

/// 新建对照实现的副本；副本已存在时，把契约、规格和验收证据的增补同步过去，不碰它的实现代码。
pub fn prepare(project: &Project, target: &Path) -> Result<Outcome> {
    let root = &project.root;
    let sources = checks::candidate(root)?.sources;
    let mark_path = target.join(MARK);

    if target.exists() {
        let mark: Mark = fs::read_to_string(&mark_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .with_context(|| tf!("{} already exists but is not a copy made by veriport shadow", "{} 已存在，但不是由 veriport shadow 建立的副本", target.display()))?;
        if Path::new(&mark.of) != root.as_path() {
            bail!("{}", tf!("{} is a copy of another project ({})", "{} 是另一个项目（{}）的副本", target.display(), mark.of));
        }
        let locked = lock::load(project)?;
        let mut wanted: Vec<String> = locked.evidence.keys().cloned().collect();
        wanted.extend(locked.contract.iter().flat_map(|contract| contract.files.keys().cloned()));
        wanted.extend(files(root)?.into_iter().filter(|rel| rel.starts_with("specs/")));
        wanted.push(LOCK.to_string());
        let mut outcome = Outcome::default();
        for rel in wanted {
            if root.join(&rel).is_file() && copy(root, target, &rel)? {
                outcome.copied += 1;
            }
        }
        return Ok(outcome);
    }

    let own: std::collections::BTreeSet<String> = attest::candidate_files(root, &sources)?
        .into_iter()
        .filter(|rel| !rel.starts_with("vendor/"))
        .collect();
    let mut outcome = Outcome { created: true, ..Default::default() };
    fs::create_dir_all(target).with_context(|| tf!("Cannot create {}", "无法创建 {}", target.display()))?;
    let target: PathBuf = fs::canonicalize(target)?;
    if target.starts_with(root) {
        let _ = fs::remove_dir(&target);
        bail!("{}", t!("The copy cannot be placed inside the project directory", "副本不能放在项目目录里面"));
    }
    let evidence = lock::glob_set(&project.guard()?.lock.evidence)?;
    let sealed = lock::load(project)?.evidence;
    for rel in files(root)? {
        if evidence.is_match(&rel) && !sealed.contains_key(&rel) {
            outcome.unsealed += 1;
        } else if own.contains(&rel) {
            outcome.left_out += 1;
        } else if !private(&rel) {
            copy(root, &target, &rel)?;
            outcome.copied += 1;
        }
    }
    let mark = Mark { of: root.to_string_lossy().into_owned(), created_at: attest::now() };
    fs::write(target.join(MARK), serde_json::to_string_pretty(&mark)? + "\n")?;
    crate::environment::inherit(root, &target)?;
    Ok(outcome)
}

/// 在 `dir` 里做的是不是第二个实现：对照副本，或者副本的里程碑分支。目录可能已经收走，那时只能看名字，
/// 名字是工作流定的 `<项目>-shadow`。
pub fn is_second(dir: &Path) -> bool {
    let home = crate::branches::home(&Project { root: dir.to_path_buf() }).root;
    origin(&home).is_some() || dir.file_name().is_some_and(|name| name.to_string_lossy().contains("-shadow"))
}

/// `dir` 是不是某个项目的对照副本；是的话返回原项目的目录。
pub fn origin(dir: &Path) -> Option<PathBuf> {
    let mark: Mark = serde_json::from_str(&fs::read_to_string(dir.join(MARK)).ok()?).ok()?;
    Some(PathBuf::from(mark.of))
}
