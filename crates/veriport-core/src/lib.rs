//! VeriPort 的核心逻辑：项目读取、锁定、写入防护、发现记录和验收报告。
//! 命令行程序和桌面界面都只是这个库的入口。

/// Pick a fixed piece of text by the output language: `t!("English", "中文")`.
#[macro_export]
macro_rules! t {
    ($en:literal, $zh:literal $(,)?) => {
        if $crate::lang::is_zh() {
            $zh
        } else {
            $en
        }
    };
}

/// `format!` in the output language: `tf!("{n} files", "{n} 个文件")`. Both format strings take the same
/// arguments; when the word order differs, number the positional ones (`{1} … {0}`).
#[macro_export]
macro_rules! tf {
    ($en:literal, $zh:literal $(, $($arg:tt)*)?) => {
        if $crate::lang::is_zh() {
            format!($zh $(, $($arg)*)?)
        } else {
            format!($en $(, $($arg)*)?)
        }
    };
}

pub mod accepted;
pub mod storage;
pub mod advice;
pub mod attest;
pub mod audit;
pub mod backup;
pub mod bench;
pub mod branches;
pub mod cast;
pub mod checks;
pub mod compare;
pub mod corpus;
pub mod crosscheck;
pub mod decide;
pub mod effort;
pub mod eval;
pub mod events;
pub mod evidence;
pub mod environment;
pub mod panel;
pub mod transport;
pub mod inputs;
pub mod hosted;
pub mod jobs;
pub mod isolation;
pub mod proof;
pub mod replay;
pub mod findings;
pub mod guard;
pub mod guard_git;
pub mod history;
pub mod host;
pub mod inquiry;
pub mod lang;
pub mod launch;
pub mod lock;
pub mod markdown;
pub mod narrate;
pub mod owners;
pub mod oversight;
pub mod documents;
pub mod drive;
pub mod tuning;
pub mod prefs;
pub mod project;
pub mod refissue;
pub mod relaxed;
pub mod rulings;
pub mod regress;
pub mod report;
pub mod retro;
pub mod sandbox;
pub mod science;
pub mod setup;
pub mod sources;
pub mod shadow;
pub mod shim;
pub mod stages;
pub mod steady;
pub mod template;
pub mod thickness;
pub mod tidy;
pub mod transcript;
pub mod trash;
pub mod tty;
pub mod transform;
pub mod worth;

mod loose;

/// 后台探测、安装和托管进程不弹出单独的控制台窗口。
fn background_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let command = std::process::Command::new(program);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        command
    };
    command
}

/// Git for Windows normally adds only its cmd directory to PATH.
/// Use the bundled POSIX shell for explicit local execution, never WSL.
pub(crate) fn local_sh() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        // VERIPORT_GIT may be a wrapper unrelated to the Git installation.
        // Keep using it for snapshots, but discover the shell independently.
        let bundled = |git: std::path::PathBuf| {
            if !git.file_name()?.eq_ignore_ascii_case("git.exe") {
                return None;
            }
            let path = git.parent()?.parent()?.join("bin/sh.exe");
            path.is_file().then_some(path)
        };
        if let Some(shell) = history::find_git().and_then(bundled).or_else(|| history::default_git().and_then(bundled)) {
            return Some(shell);
        }
    }
    launch::which("sh")
}

pub(crate) fn shell_command() -> std::process::Command {
    #[cfg(windows)]
    if let Some(shell) = local_sh() {
        return background_command(shell);
    }
    background_command("sh")
}

/// 让命令行在输出管道被关闭时（例如接了 `| head`）安静退出，而不是报错崩溃。
pub fn quiet_on_closed_pipe() {
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

pub use project::Project;
