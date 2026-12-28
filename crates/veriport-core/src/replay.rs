//! Explicitly portable reference commands. No shell fragments from historical
//! RUN.json files are replayed during verification.
use crate::{eval::ReferenceRun, lock};
use anyhow::{ensure, Context, Result};
use std::path::PathBuf;

pub(crate) fn portable_name(command: &str) -> Result<&str> {
    ensure!(
        !command.chars().any(char::is_control),
        "control character in reference command"
    );
    let mut parts = command.split_whitespace();
    let name = parts.next().context("missing reference command")?;
    ensure!(
        name.as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            && !matches!(
                name.to_ascii_lowercase().as_str(),
                "wsl"
                    | "wsl.exe"
                    | "sh"
                    | "cmd"
                    | "bash"
                    | "env"
                    | "powershell"
                    | "pwsh"
                    | "sudo"
                    | "python"
                    | "python3"
                    | "perl"
                    | "node"
            ),
        "portable reference must be a named program on the execution host"
    );
    let args: Vec<_> = parts.collect();
    ensure!(
        args.contains(&"{input}")
            && args.contains(&"{out}")
            && args.iter().all(|s| matches!(*s, "{input}" | "{out}")
                || (s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_=+".contains(&b))
                    && !s.contains(".."))),
        "reference replay requires separate {{input}} and {{out}} arguments and literal options"
    );
    Ok(name)
}

fn resolve(command: &str) -> Result<PathBuf> {
    let name = portable_name(command)?;
    let path = match std::env::var_os("VERIPORT_REFERENCE_DIR") {
        Some(root) => PathBuf::from(root).join(name),
        None => crate::launch::which(name).context("reference program is unavailable")?,
    };
    ensure!(
        path.is_absolute() && path.is_file(),
        "reference program requires an absolute installation directory"
    );
    ensure!(
        !path.is_symlink(),
        "use a regular, versioned reference executable"
    );
    Ok(path)
}

pub(crate) fn program(command: &str) -> Result<String> {
    lock::hash_file(&resolve(command)?)
}

/// Execute exactly the program whose bytes are recorded. Never pass the
/// original whitespace (which could include a shell separator) to sh.
pub(crate) fn script(command: &str, restricted: bool) -> Result<String> {
    let path = resolve(command)?;
    let mut args = command.split_whitespace();
    let name = args.next().context("missing reference command")?;
    let path = if restricted {
        ensure!(
            std::env::var_os("VERIPORT_REFERENCE_DIR").is_some(),
            "provision VERIPORT_REFERENCE_DIR for isolated replay"
        );
        PathBuf::from("/opt/reference").join(name)
    } else {
        path
    };
    Ok(format!(
        "{} {}",
        crate::eval::sh_quote(&path),
        args.collect::<Vec<_>>().join(" ")
    ))
}

pub(crate) fn permitted(run: &ReferenceRun) -> bool {
    !run.program_sha256.is_empty()
        && std::env::var_os("VERIPORT_REFERENCE_DIR").is_some()
        && program(&run.command).is_ok_and(|hash| hash == run.program_sha256)
}

pub(crate) fn allowed(run: &ReferenceRun, strict: bool) -> bool {
    if !run.program_sha256.is_empty() {
        return permitted(run);
    }
    if strict || run.command.chars().any(char::is_control) {
        return false;
    }
    // Legacy timing of an explicitly local reference script. No redirections,
    // shell substitutions, absolute paths or arbitrary arguments are accepted.
    let words: Vec<_> = run.command.split_whitespace().collect();
    matches!(words.as_slice(),["sh"|"bash",script,"{input}","{out}"]
        if script.strip_prefix("references/").is_some_and(|p| !p.is_empty() && !p.starts_with('.') &&
        p.bytes().all(|b|b.is_ascii_alphanumeric()||b".-_".contains(&b))))
}
