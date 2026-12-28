//! 进程沙箱：评估器运行被评估的程序时，不让它读到参考结果和留出数据，
//! 不让它改动验收证据，运行阶段不让它联网。
//!
//! macOS 用系统自带的 sandbox-exec，Linux 用 bubblewrap。两者都不可用时退回无沙箱，
//! 评估结果里会如实记录。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sandbox {
    None,
    Seatbelt,
    Bubblewrap,
}

impl Sandbox {
    pub fn label(self) -> &'static str {
        match self {
            Sandbox::None => "none",
            Sandbox::Seatbelt => "sandbox-exec",
            Sandbox::Bubblewrap => "bwrap",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Policy {
    /// 被评估的程序不可读取的目录。
    pub deny_read: Vec<PathBuf>,
    /// 不可写入的目录。
    pub read_only: Vec<PathBuf>,
    /// 在 `read_only` 之内仍然允许写入的目录。
    pub writable: Vec<PathBuf>,
    pub network: bool,
}

fn works(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn seatbelt_available() -> bool {
    Path::new("/usr/bin/sandbox-exec").exists()
        && works("/usr/bin/sandbox-exec", &["-p", "(version 1)(allow default)", "/usr/bin/true"])
}

fn bubblewrap_available() -> bool {
    works("bwrap", &["--ro-bind", "/", "/", "true"])
}

/// `preference`：`auto`（默认）、`none`、`sandbox-exec` 或 `bwrap`。
pub fn detect(preference: &str) -> Result<Sandbox> {
    match preference {
        "none" => Ok(Sandbox::None),
        "required" => {
            let selected = detect("auto")?;
            if selected == Sandbox::None {
                bail!("{}",t!("A working sandbox is required", "需要可用的沙箱"));
            }
            Ok(selected)
        }
        "sandbox-exec" if seatbelt_available() => Ok(Sandbox::Seatbelt),
        "bwrap" if bubblewrap_available() => Ok(Sandbox::Bubblewrap),
        "sandbox-exec" | "bwrap" => bail!("{}", tf!("Sandbox {preference} is not available on this machine", "沙箱 {preference} 在这台机器上不可用")),
        "auto" | "" => Ok(if seatbelt_available() {
            Sandbox::Seatbelt
        } else if bubblewrap_available() {
            Sandbox::Bubblewrap
        } else {
            Sandbox::None
        }),
        other => bail!(
            "{}",
            tf!(
                "Unknown sandbox type {other}, available: auto, none, sandbox-exec, bwrap",
                "未知的沙箱类型 {other}，可选：auto、none、sandbox-exec、bwrap"
            )
        ),
    }
}

fn sbpl_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    format!("(subpath \"{text}\")")
}

fn seatbelt_profile(policy: &Policy) -> String {
    // 规则按顺序生效，后面的覆盖前面的：先整体放行，再逐项收紧，最后放开工作目录。
    let mut profile = String::from("(version 1)\n(allow default)\n");
    if !policy.network {
        profile.push_str("(deny network*)\n");
    }
    for path in &policy.deny_read {
        profile.push_str(&format!("(deny file-read* {})\n", sbpl_path(path)));
    }
    for path in &policy.read_only {
        profile.push_str(&format!("(deny file-write* {})\n", sbpl_path(path)));
    }
    for path in &policy.writable {
        profile.push_str(&format!("(allow file-write* {})\n", sbpl_path(path)));
    }
    profile
}

/// 在沙箱里用 `sh -c` 执行一段脚本。
pub fn command(sandbox: Sandbox, policy: &Policy, script: &str) -> Command {
    match sandbox {
        Sandbox::None => {
            let mut command = crate::shell_command();
            command.arg("-c").arg(script);
            command
        }
        Sandbox::Seatbelt => {
            let mut command = Command::new("/usr/bin/sandbox-exec");
            command.arg("-p").arg(seatbelt_profile(policy)).args(["sh", "-c", script]);
            command
        }
        Sandbox::Bubblewrap => {
            // 挂载按顺序叠加：先整盘可写，再把证据目录改成只读，用空的 tmpfs 盖住不可读的目录，
            // 最后把工作目录重新挂成可写。
            let mut command = Command::new("bwrap");
            command.args(["--bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--die-with-parent"]);
            for path in policy.read_only.iter().filter(|p| p.exists()) {
                command.arg("--ro-bind").arg(path).arg(path);
            }
            for path in policy.deny_read.iter().filter(|p| p.exists()) {
                command.arg("--tmpfs").arg(path);
            }
            for path in policy.writable.iter().filter(|p| p.exists()) {
                command.arg("--bind").arg(path).arg(path);
            }
            if !policy.network {
                command.arg("--unshare-net");
            }
            command.args(["sh", "-c", script]);
            command
        }
    }
}
