//! 把文件夹移到系统的废纸篓：删错了还能找回来。
//!
//! 移不进去就报错，绝不改成直接删除。设了 [`TRASH_ENV`] 时改移到那个目录：
//! 集群上家目录的配额常常放不下，测试也不该往使用者的废纸篓里放东西。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

pub const TRASH_ENV: &str = "VERIPORT_TRASH";

/// 移走 `path`（文件或文件夹）。`path` 要是绝对路径。
pub fn put(path: &Path) -> Result<()> {
    if !path.is_absolute() || path.file_name().is_none() {
        bail!("{}", tf!("not a full path: {}", "不是完整的路径：{}", path.display()));
    }
    let done = match std::env::var_os(TRASH_ENV).filter(|dir| !dir.is_empty()) {
        Some(dir) => into_folder(path, &PathBuf::from(dir)),
        None => system(path),
    };
    done.with_context(|| tf!("cannot move {} to the trash", "无法把 {} 移到废纸篓", path.display()))
}

fn into_folder(path: &Path, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let free = (1..).map(|n| dir.join(if n == 1 { name.clone() } else { format!("{name} {n}") })).find(|target| fs::symlink_metadata(target).is_err());
    fs::rename(path, free.context("no free name")?)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn system(path: &Path) -> Result<()> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let text = path.to_str().context(t!("the path is not valid UTF-8", "路径不是合法的 UTF-8"))?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None).map_err(|error| anyhow::anyhow!("{}", error.localizedDescription()))
}

#[cfg(windows)]
fn system(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NO_UI, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW};
    // 这个接口不认 `\\?\` 开头的扩展路径；路径列表以两个零结尾。
    let text = path.to_string_lossy();
    let plain = PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text));
    let from: Vec<u16> = plain.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut operation = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: from.as_ptr(), fFlags: (FOF_ALLOWUNDO | FOF_NO_UI | FOF_WANTNUKEWARNING) as u16, ..Default::default() };
    // SAFETY: `from` 在调用期间一直有效，其余指针为空。
    let code = unsafe { SHFileOperationW(&mut operation) };
    if code != 0 || operation.fAnyOperationsAborted != 0 {
        bail!("{}", tf!("the Recycle Bin refused it (code {code})", "回收站没有接收（代码 {code}）"));
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system(path: &Path) -> Result<()> {
    let home = std::env::home_dir().context("no home directory")?;
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|dir| dir.is_absolute()).unwrap_or_else(|| home.join(".local/share"));
    freedesktop(path, &data.join("Trash"))
}

/// Linux 桌面共用的废纸篓约定（FreeDesktop Trash 1.0）。跨磁盘不能直接移动，
/// 那时用那块磁盘顶层的 `.Trash-<用户编号>`。
#[cfg(all(unix, any(test, not(target_os = "macos"))))]
fn freedesktop(path: &Path, home_trash: &Path) -> Result<()> {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let private = |dir: &Path| fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).with_context(|| dir.display().to_string());
    private(home_trash)?;
    let device = fs::symlink_metadata(path)?.dev();
    let (trash, shown) = if fs::metadata(home_trash)?.dev() == device {
        (home_trash.to_path_buf(), path.to_path_buf())
    } else {
        let top = path.ancestors().skip(1).take_while(|dir| fs::metadata(dir).is_ok_and(|meta| meta.dev() == device)).last().context("no mount point")?;
        // SAFETY: 只读取当前用户的编号。
        let user = unsafe { libc::getuid() };
        let trash = top.join(format!(".Trash-{user}"));
        private(&trash)?;
        let meta = fs::symlink_metadata(&trash)?;
        if !meta.is_dir() || meta.uid() != user {
            bail!("{}", tf!("{} is not a folder of yours", "{} 不是你自己的文件夹", trash.display()));
        }
        (trash, path.strip_prefix(top)?.to_path_buf())
    };
    let (files, info) = (trash.join("files"), trash.join("info"));
    private(&files)?;
    private(&info)?;
    let escaped: String = shown.as_os_str().as_bytes().iter().map(|byte| match byte {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => (*byte as char).to_string(),
        other => format!("%{other:02X}"),
    }).collect();
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    for n in 1..10_000 {
        let name = if n == 1 { name.clone() } else { format!("{name}.{n}") };
        let note = info.join(format!("{name}.trashinfo"));
        // 说明文件建成了，这个名字就归我们。
        let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(&note) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        };
        let moved = if fs::symlink_metadata(files.join(&name)).is_ok() {
            Err(std::io::ErrorKind::AlreadyExists.into())
        } else {
            write!(file, "[Trash Info]\nPath={escaped}\nDeletionDate={}\n", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S")).and_then(|()| fs::rename(path, files.join(&name)))
        };
        match moved {
            Ok(()) => return Ok(()),
            Err(error) => {
                let _ = fs::remove_file(&note);
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(error.into());
                }
            }
        }
    }
    bail!("no free name")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_linux_trash_keeps_what_is_needed_to_put_a_folder_back() {
        let dir = std::env::temp_dir().join(format!("veriport-trash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let trash = dir.join("Trash");
        for text in ["one", "two"] {
            let folder = dir.join("my 端口");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("a"), text).unwrap();
            freedesktop(&folder, &trash).unwrap();
            assert!(!folder.exists());
        }
        // 同名的第二个不盖掉第一个。
        assert_eq!(fs::read_to_string(trash.join("files/my 端口/a")).unwrap(), "one");
        assert_eq!(fs::read_to_string(trash.join("files/my 端口.2/a")).unwrap(), "two");
        let info = fs::read_to_string(trash.join("info/my 端口.2.trashinfo")).unwrap();
        assert!(info.starts_with("[Trash Info]\nPath=/") && info.contains("/my%20%E7%AB%AF%E5%8F%A3\nDeletionDate="), "{info}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
