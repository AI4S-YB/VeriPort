//! Local, crash-safe file publication. Project metadata stays on one OS/host.
//! An OS file lock alone does not coordinate Windows and WSL on /mnt/c.
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::project::{unique, Project};
use anyhow::{bail, ensure, Context, Result};

pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("missing parent directory")?;
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".veriport-{}.busy", unique()));
    let result = (|| -> Result<()> {
        let mut file = private_new(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.with_context(|| format!("writing {}", path.display()))
}

pub(crate) fn private_new(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

pub fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    Ok(())
}

/// Only removes directories successfully created by this process.
pub(crate) struct Scratch(pub PathBuf);
impl Scratch {
    pub fn new(parent: &Path) -> Result<Self> {
        let path = parent.join(format!(".veriport-{}.busy", unique()));
        #[allow(unused_mut)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Validate before joining user-supplied paths on either platform, even on Unix.
pub fn relative(value: &str) -> Result<String> {
    let rel = value.replace('\\', "/");
    for part in rel.split('/') {
        ensure!(
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.contains(':')
                && !part.ends_with([' ', '.'])
                && !part.chars().any(char::is_control)
                && !part.eq_ignore_ascii_case(".git"),
            "invalid relative path: {value}"
        );
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        ensure!(
            !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !((stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.len() == 4
                    && stem.as_bytes()[3].is_ascii_digit()),
            "reserved path: {value}"
        );
    }
    Ok(rel)
}

pub(crate) fn check_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in relative(rel)?.split('/') {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "refusing symbolic link: {}",
                    path.display()
                );
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(
                        meta.file_attributes() & 0x400 == 0,
                        "refusing reparse point: {}",
                        path.display()
                    );
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}

const PUBLISHER: &str = "veriport/.publisher.busy";

pub fn publisher() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| format!("{}@{}", std::env::consts::OS, crate::attest::hostname()))
}

/// The marker is private to a checkout. File creation arbitrates the first
/// writer even across platforms that do not share advisory locks.
pub fn claim(project: &Project) -> Result<()> {
    crate::environment::require_scheduler(&project.root)?;
    let path = check_path(&project.root, PUBLISHER)?;
    if !path.try_exists()? {
        match private_new(&path) {
            Ok(mut f) => {
                writeln!(f, "{}", publisher())?;
                f.sync_all()?;
                return Ok(());
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }
    verify_owner(project)
}

pub fn verify_owner(project: &Project) -> Result<()> {
    let path = check_path(&project.root, PUBLISHER)?;
    if !path.try_exists()? {
        return Ok(());
    }
    let owner = fs::read_to_string(path)?;
    let owner = owner.trim();
    if owner != publisher() {
        bail!("{}", tf!("This checkout belongs to {owner}. Run on that host or use a separate checkout. No files were published",
            "该工作副本由 {owner} 管理。请在原主机操作或使用独立工作副本，未发布文件"));
    }
    Ok(())
}

/// Captures run concurrently in private directories. Global sealing must
/// never include their unfinished case definitions or fixtures.
pub(crate) fn capture_gate(project: &Project, publishing: bool) -> Result<File> {
    claim(project)?;
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(project.path("veriport/.capture.busy"))?;
    if publishing {
        f.try_lock().context(t!(
            "A reference capture is still active, try sealing later",
            "仍有参考采集正在执行，请稍后封存"
        ))?;
    } else {
        f.lock_shared()?;
    }
    Ok(f)
}
