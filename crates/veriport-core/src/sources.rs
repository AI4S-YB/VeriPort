//! Documentation that lies next to the reference program but was not collected.
//! Whether the program computes what it claims can only be judged against its
//! documentation. An agent that overlooks the README compares the code with
//! itself and finds that everything agrees.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::{lock, project, Project};

const REFERENCES: &str = "references";
const LARGEST: u64 = 64 * 1024 * 1024;
/// The surroundings can be a home directory. Give up looking, not the approval.
const ENTRIES: usize = 20_000;
const DEPTH: usize = 4;
const TEXT: [&str; 7] = ["md", "markdown", "rst", "adoc", "rmd", "rd", "org"];
const PLACES: [&str; 5] = ["doc", "docs", "documentation", "man", "vignettes"];

fn lower(path: &Path) -> (String, String) {
    let part = |text: Option<&std::ffi::OsStr>| text.unwrap_or_default().to_string_lossy().to_lowercase();
    (part(path.file_stem()), part(path.extension()))
}

/// `programs` are the names of the reference programs found in the same tree.
fn is_document(path: &Path, programs: &BTreeSet<String>) -> bool {
    let (stem, ext) = lower(path);
    if ["agents", "claude", "gemini", "license", "licence", "copying", "changelog", "contributing", "code_of_conduct", "security"].contains(&stem.as_str()) {
        return false;
    }
    let printed = ["", "txt", "pdf", "docx", "html", "tex"].contains(&ext.as_str()) || matches!(ext.as_str(), "1" | "7");
    let named = ["readme", "manual", "usage", "methods", "guide", "documentation"].iter().any(|name| stem.starts_with(name))
        || ["说明", "文档", "手册", "方法"].iter().any(|name| stem.contains(name))
        || (!ext.is_empty() && programs.contains(&stem));
    let in_place = path.parent().and_then(Path::file_name).is_some_and(|dir| PLACES.contains(&dir.to_string_lossy().to_lowercase().as_str()));
    TEXT.contains(&ext.as_str()) || (printed && (named || (in_place && !ext.is_empty())))
}

fn walk(dir: &Path, depth: usize, left: &mut usize, enter: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if *left == 0 {
            return;
        }
        *left -= 1;
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_file() {
            out.push(path);
        } else if kind.is_dir() && depth > 0 && enter(&path) {
            walk(&path, depth - 1, left, enter, out);
        }
    }
}

/// Content of a file, for comparison. Empty and huge files identify nothing.
fn digest(path: &Path) -> Option<String> {
    let size = fs::metadata(path).ok()?.len();
    (size > 0 && size <= LARGEST).then(|| lock::hash_file(path).ok())?
}

/// Documents around the place the reference program was copied from that have
/// no copy under `references/`. Empty when that place cannot be recognized.
pub fn uncollected(project: &Project) -> Result<Vec<PathBuf>> {
    let root = fs::canonicalize(&project.root)?;
    let hidden = |path: &Path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.'));
    let mut kept = Vec::new();
    walk(&root.join(REFERENCES), 32, &mut usize::MAX.clone(), &|path| !hidden(path), &mut kept);
    let mut by_name: BTreeMap<_, Vec<&PathBuf>> = BTreeMap::new();
    for path in &kept {
        by_name.entry(path.file_name().unwrap_or_default().to_owned()).or_default().push(path);
    }
    let copied = |path: &Path| {
        let same = by_name.get(path.file_name().unwrap_or_default());
        same.is_some_and(|copies| digest(path).is_some_and(|content| copies.iter().any(|copy| digest(copy).as_ref() == Some(&content))))
    };

    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).and_then(|dir| fs::canonicalize(dir).ok());
    // The project is usually created next to the program, or right around it.
    let mut found = BTreeSet::new();
    for (base, inside) in root.parent().map(|parent| (parent.to_path_buf(), false)).into_iter().chain([(root.clone(), true)]) {
        let enter = |path: &Path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            !hidden(path)
                && !["target", "node_modules"].contains(&name.as_str())
                // Another project, a milestone branch, the shadow or this one.
                && !path.join(project::GUARD).exists()
                && (!inside || !crate::template::has_dir(&name))
        };
        let mut files = Vec::new();
        // Below the home directory lie other people's projects and protected folders.
        let depth = if home.as_ref() == Some(&base) { 0 } else { DEPTH };
        walk(&base, depth, &mut ENTRIES.clone(), &enter, &mut files);
        let origins: Vec<&PathBuf> = files
            .iter()
            .filter(|path| !is_document(path, &BTreeSet::new()) && !["license", "copying", "makefile"].contains(&lower(path).0.as_str()))
            .filter(|path| copied(path))
            .collect();
        let programs: BTreeSet<String> = origins.iter().map(|path| lower(path).0).collect();
        // Its own directory and those above it, down from `base`, with their doc/.
        let around: BTreeSet<&Path> =
            origins.iter().flat_map(|path| path.ancestors().skip(1).take_while(|dir| dir.starts_with(&base))).collect();
        for path in files.iter().filter(|path| is_document(path, &programs)) {
            let Some(dir) = path.parent() else { continue };
            let in_docs = dir.file_name().is_some_and(|name| PLACES.contains(&name.to_string_lossy().to_lowercase().as_str()))
                && dir.parent().is_some_and(|up| around.contains(up));
            if (around.contains(dir) || in_docs) && !collected(path, &kept) {
                found.insert(path.clone());
            }
        }
    }
    Ok(found.into_iter().collect())
}

/// A copy counts under any name.
fn collected(path: &Path, kept: &[PathBuf]) -> bool {
    let Ok(size) = fs::metadata(path).map(|meta| meta.len()) else { return true };
    if size == 0 || size > LARGEST {
        return true;
    }
    let content = digest(path);
    kept.iter().any(|copy| fs::metadata(copy).is_ok_and(|meta| meta.len() == size) && digest(copy) == content)
}

pub fn require_collected(project: &Project) -> Result<()> {
    let missing = uncollected(project)?;
    if missing.is_empty() {
        return Ok(());
    }
    const SHOWN: usize = 12;
    let mut list: Vec<String> = missing.iter().take(SHOWN).map(|path| format!("  {}", path.display())).collect();
    if missing.len() > SHOWN {
        list.push(tf!("  and {} more", "  还有 {} 份", missing.len() - SHOWN));
    }
    bail!(
        "{}",
        tf!(
            "documentation next to the reference program was not collected:\n{}\nRead it, copy it unchanged under references/upstream/, and compare its definitions with the code in the section \"Definitions: documentation versus code\" of veriport/profile.md",
            "参考软件旁边的文档没有收进项目：\n{}\n先读这些文档，原样复制到 references/upstream/，再在 veriport/profile.md 的“Definitions: documentation versus code”一节里把文档的定义和代码逐项对照",
            list.join("\n")
        )
    )
}
