//! Git capability checks and conservative recovery of an interrupted git init.
use super::{branches, git_path, guard, launch, Git, Kind, Project};
use crate::storage;
use anyhow::{ensure, Context, Result};
use std::{fs, io::Write, path::Path};

/// Older launchers stripped extended Windows path prefixes with a CMD
/// replacement, which turns an unset GIT_OBJECT_DIRECTORY into "\\?\=".
/// Git paths are normalized natively now. Only unwrap a literal, path-only
/// forwarder. Preserve arbitrary wrappers and their additional options.
#[cfg(windows)]
pub(super) fn path_shim(path: &Path) -> Option<std::path::PathBuf> {
    if !path.extension()?.eq_ignore_ascii_case("cmd") && !path.extension()?.eq_ignore_ascii_case("bat") {
        return None;
    }
    if fs::metadata(path).ok()?.len() > 4096 {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let mut command = None;
    let mut strips = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || ["@echo off", "setlocal", "exit /b %errorlevel%"].iter().any(|s| line.eq_ignore_ascii_case(s)) {
            continue;
        }
        let variables = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"];
        if variables.iter().any(|name| line.eq_ignore_ascii_case(&format!(r#"set "{name}=%{name}:\\?\=%""#))) {
            strips = true;
            continue;
        }
        if command.is_some() {
            return None;
        }
        let exe = line.strip_prefix('"')?.strip_suffix("\" %*")?;
        let target = Path::new(exe);
        if exe.contains(['"', '%', '!']) || !target.is_absolute() || !target.file_name()?.eq_ignore_ascii_case("git.exe") || !target.is_file() {
            return None;
        }
        command = Some(target.to_owned());
    }
    command.filter(|_| strips)
}

/// Also protect a later manual git add -A, outside VeriPort's own guard.
pub(super) fn exclude(dir: &Path) -> Result<()> {
    let info = dir.join("info");
    fs::create_dir(&info)?;
    let mut file = fs::File::create_new(info.join("exclude"))?;
    writeln!(file, "holdout/\n/references/\n/{}/\n{}", launch::RUNS_DIR, guard::KEY_FILE)?;
    Ok(())
}

/// Test the actual git program and filesystem before spending time on a port.
/// Both the throwaway repository and its worktree are inside our scratch dir.
pub fn check_worktrees(root: &Path) -> Result<()> {
    let check = || -> Result<()> {
        let scratch = storage::Scratch::new(root.parent().context("project needs a parent directory")?)?;
        let repo = scratch.0.join("repo");
        let target = scratch.0.join("repo-M1");
        fs::create_dir(&repo)?;
        let git = Git::initialize(&repo)?;
        let tree = git.line(&["write-tree"])?;
        let base = git.line(&["commit-tree", &tree, "-m", "VeriPort worktree check"])?;
        git.run(&["worktree", "add", "--no-checkout", "--quiet", "-b", "veriport-milestone/M1", &git_path(&target).to_string_lossy(), &base], None)?;
        let own = Git::open(&target)?.context("missing worktree")?;
        own.run(&["read-tree", &base], None)?;
        ensure!(own.line(&["rev-parse", "HEAD"])? == base, "unexpected worktree HEAD");
        Ok(())
    };
    check().context(t!(
        "Cannot create Git snapshots and milestone worktrees. Check permissions in the parent directory and VERIPORT_GIT (on Windows select git.exe)",
        "无法创建 Git 快照或里程碑工作树。请检查上级目录写权限和 VERIPORT_GIT，Windows 请使用 git.exe"
    ))
}

// A failed Git for Windows init with an empty template leaves only these
// files and empty directories. Do not trust any other layout or configuration.
fn interrupted(dir: &Path) -> Result<()> {
    fn exact(dir: &Path, expected: &[&str]) -> Result<()> {
        let mut names = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            names.push(entry.file_name());
            ensure!(names.len() <= expected.len(), "unexpected Git metadata");
        }
        ensure!(names.len() == expected.len() && expected.iter().all(|name| names.iter().any(|n| n == name)), "unexpected Git metadata");
        Ok(())
    }
    for (rel, folder) in [("", true), ("refs", true), ("refs/heads", true), ("refs/tags", true), ("HEAD", false), ("config", false)] {
        let path = if rel.is_empty() { dir.to_owned() } else { dir.join(rel) };
        let meta = fs::symlink_metadata(&path)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(meta.file_attributes() & 0x400 == 0, "Git reparse point");
        }
        ensure!(if folder { meta.is_dir() } else { meta.is_file() && meta.len() <= 512 }, "unexpected Git entry");
    }
    exact(dir, &["refs", "config", "HEAD"])?;
    exact(&dir.join("refs"), &["heads", "tags"])?;
    exact(&dir.join("refs/heads"), &[])?;
    exact(&dir.join("refs/tags"), &[])?;
    let head = fs::read_to_string(dir.join("HEAD"))?;
    ensure!(matches!(head.as_str(), "ref: refs/heads/master\n" | "ref: refs/heads/main\n"), "unexpected HEAD");
    let config = fs::read_to_string(dir.join("config"))?;
    ensure!(config == "[core]\n\trepositoryformatversion = 0\n\tfilemode = false\n\tbare = false\n\tlogallrefupdates = true\n\tsymlinks = false\n\tignorecase = true\n", "unexpected Git configuration");
    Ok(())
}

/// Complete an empty Windows init without replacing any file, creating a
/// branch on the user's HEAD or trusting a repository with potential history.
pub fn recover_git(project: &Project, apply: bool) -> Result<String> {
    ensure!(branches::mark(&project.root).is_none() && !project.path(branches::FILE).try_exists()?, "project already has milestone branches");
    let dir = project.path(".git");
    let inspect = || interrupted(&dir).context(t!(
        "Not an empty interrupted Git for Windows initialization. Recovery refused. Preserve the repository and inspect it manually.",
        "与 Git for Windows 初始化中断留下的空仓库不符。拒绝修复，请保留仓库并手动核查。"
    ));
    inspect()?;
    if !apply {
        return Ok(t!(
            "No changes made. veriport recover --git --apply will add .git/objects, .git/info/exclude and a first snapshot on veriport-snapshots. HEAD, config and project files stay in place.",
            "未作修改。运行 veriport recover --git --apply 将补建 .git/objects 和 .git/info/exclude，保存首份快照到 veriport-snapshots。保留 HEAD、配置及现有项目文件。"
        ).into());
    }
    check_worktrees(&project.root)?;
    let _writer = project.exclusive("git-recovery")?;
    inspect()?;
    exclude(&dir)?;
    fs::create_dir(dir.join("objects"))?;
    let id = super::snapshot(project, Kind::Other, "First snapshot after Git recovery", None)?;
    Ok(tf!("Created snapshot {id}. No existing files were replaced.", "已保存快照 {id}，未替换已有文件。"))
}
