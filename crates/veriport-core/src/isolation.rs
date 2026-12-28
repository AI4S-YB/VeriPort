//! Minimum Linux filesystem for a restricted evaluator or isolated worker.
//! No inherited environment or host root mount. Candidate jobs see only their
//! own copy, one staged input and one writable output directory.
use crate::{attest, storage};
use anyhow::{ensure, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn bind(cmd: &mut Command, source: &Path, target: &Path, write: bool) {
    cmd.arg(if write { "--bind" } else { "--ro-bind" })
        .arg(source)
        .arg(target);
}

fn protect(path: &Path) -> Result<()> {
    let resolved = path.canonicalize()?;
    let key = attest::default_key_path();
    if key.is_file() {
        ensure!(
            !key.canonicalize()?.starts_with(&resolved),
            "a sandbox mount would expose the signing key"
        );
    }
    Ok(())
}

fn base(toolchain: bool, reference: bool) -> Result<Command> {
    ensure!(
        cfg!(target_os = "linux"),
        "restricted execution requires a Linux service with bubblewrap"
    );
    let bwrap = crate::launch::which("bwrap").context("bubblewrap is required")?;
    let mut cmd = crate::background_command(bwrap);
    cmd.env_clear().args([
        "--unshare-all",
        "--new-session",
        "--die-with-parent",
        "--cap-drop",
        "ALL",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--dir",
        "/tmp/home",
        "--dir",
        "/run",
    ]);
    for name in [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc/ld.so.cache",
        "/etc/alternatives",
    ] {
        let path = Path::new(name);
        if path.exists() {
            protect(path)?;
            bind(&mut cmd, path, path, false);
        }
    }
    let mut search = String::from("/usr/local/bin:/usr/bin:/bin");
    if let Some(path) = std::env::var_os("VERIPORT_REFERENCE_DIR")
        .filter(|_| reference)
        .map(PathBuf::from)
    {
        ensure!(
            path.is_absolute() && path.is_dir(),
            "invalid service reference directory"
        );
        protect(&path)?;
        bind(&mut cmd, &path, Path::new("/opt/reference"), false);
        search = format!("/opt/reference:{search}");
    }
    if toolchain {
        // The service chooses the toolchain. A submitted rust-toolchain file
        // cannot install or select one on the evaluator.
        if let Ok(output) = crate::background_command("rustc")
            .args(["--print", "sysroot"])
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::null())
            .output()
        {
            let tools = PathBuf::from(String::from_utf8(output.stdout)?.trim());
            if output.status.success()
                && tools.is_absolute()
                && tools.join("bin/rustc").is_file()
                && tools != Path::new("/usr")
            {
                protect(&tools)?;
                bind(&mut cmd, &tools, Path::new("/opt/toolchain"), false);
                search = format!("/opt/toolchain/bin:{search}");
            }
        }
        let registry = std::env::var_os("VERIPORT_OFFLINE_REGISTRY")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("CARGO_HOME")
                    .map(PathBuf::from)
                    .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")))
                    .map(|p| p.join("registry"))
            });
        cmd.args(["--dir", "/tmp/cargo"]);
        if let Some(path) = registry.filter(|p| p.is_absolute() && p.is_dir()) {
            protect(&path)?;
            bind(&mut cmd, &path, Path::new("/tmp/cargo/registry"), false);
        }
        cmd.env("CARGO_HOME", "/tmp/cargo")
            .env("CARGO_NET_OFFLINE", "true");
    }
    cmd.env("PATH", search)
        .env("HOME", "/tmp/home")
        .env("LANG", "C.UTF-8")
        .env("LC_ALL", "C.UTF-8")
        .env("TMPDIR", "/tmp")
        .env("CARGO_TERM_COLOR", "never");
    Ok(cmd)
}

/// Probe isolation before allowing untrusted code to run. Missing support
/// for any namespace or a visible sentinel fails the operation.
pub fn probe() -> Result<()> {
    let tmp = storage::Scratch::new(&std::env::temp_dir())?;
    let sentinel = tmp.0.join("private");
    std::fs::write(&sentinel, b"sentinel")?;
    let status=base(false,false)?.args(["--chdir","/tmp","--","sh","-c",
        "test ! -e \"$1\" && test ! -e /proc/1/root\"$1\" && test ! -e /sys/class/net/eth0 && test -z \"$SSH_AUTH_SOCK\"","check"])
        .arg(&sentinel).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    ensure!(status.success(), "bubblewrap isolation probe failed");
    Ok(())
}

/// A dedicated host may have a site-managed VM/container launcher. It is
/// installed by the administrator and cannot be named by a project or SSH
/// payload. It must enforce the same mount and clean-up contract as bwrap.
fn dedicated(
    candidate: &Path,
    logs: &Path,
    input: Option<&Path>,
    script: &str,
    reference: bool,
) -> Result<Command> {
    let path = std::env::var_os("VERIPORT_DEDICATED_RUNNER")
        .map(PathBuf::from)
        .context("dedicated evaluator runner is not provisioned")?;
    ensure!(
        path.is_absolute() && path.is_file(),
        "invalid dedicated evaluator runner"
    );
    let mut cmd = crate::background_command(path);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .arg(if reference {
            "reference"
        } else if input.is_some() {
            "case"
        } else {
            "build"
        })
        .arg(if reference { Path::new("-") } else { candidate })
        .arg(logs)
        .arg(input.unwrap_or_else(|| Path::new("-")))
        .arg(script);
    Ok(cmd)
}

pub(crate) fn probe_dedicated() -> Result<()> {
    let tmp = storage::Scratch::new(&std::env::temp_dir())?;
    let private = tmp.0.join("private");
    std::fs::write(&private, b"private")?;
    let candidate = tmp.0.join("candidate");
    let logs = tmp.0.join("logs");
    let input = tmp.0.join("input");
    for p in [&candidate, &logs, &input] {
        std::fs::create_dir(p)?;
    }
    std::fs::write(input.join("item"), b"item")?;
    let fixture = candidate.join("tests/fixtures");
    std::fs::create_dir_all(&fixture)?;
    std::fs::write(fixture.join("item"), b"fixture")?;
    for (src, reference) in [
        (None, false),
        (Some(input.as_path()), false),
        (Some(input.as_path()), true),
    ] {
        let quote = crate::eval::sh_quote;
        let mut script = format!(
            "set -eu; test ! -e {}; test -z \"${{SSH_AUTH_SOCK-}}\"; test -z \"${{VERIPORT_HOME-}}\"; ",
            quote(&private)
        );
        if src.is_some() {
            script.push_str(&format!("test -r {0}/item; test ! -w {0}; ", quote(&input)));
        } else {
            script.push_str(&format!(
                "test -r {0}/item; test ! -w {0}; ",
                quote(&fixture)
            ));
        }
        script.push_str(&format!(
            "test {} {}; echo ok > {}/probe",
            if reference {
                "! -e"
            } else if src.is_some() {
                "! -w"
            } else {
                "-w"
            },
            quote(&candidate),
            quote(&logs)
        ));
        let status = dedicated(&candidate, &logs, src, &script, reference)?
            .current_dir(&logs)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(
            status.success() && std::fs::read(logs.join("probe"))? == b"ok\n",
            "dedicated runner failed isolation probe"
        );
        std::fs::remove_file(logs.join("probe"))?;
    }
    Ok(())
}

pub(crate) fn evaluation(
    candidate: &Path,
    logs: &Path,
    input: Option<&Path>,
    script: &str,
    reference: bool,
    external: bool,
) -> Result<Command> {
    let building = input.is_none();
    protect(candidate)?;
    protect(logs)?;
    if let Some(input) = input {
        protect(input)?;
    }
    if external {
        return dedicated(candidate, logs, input, script, reference);
    }
    let mut cmd = base(building, reference)?;
    if !reference {
        bind(&mut cmd, candidate, candidate, building);
        let fixtures = candidate.join("tests/fixtures");
        if building && fixtures.try_exists()? {
            storage::check_path(candidate, "tests/fixtures")?;
            bind(&mut cmd, &fixtures, &fixtures, false);
        }
    }
    if let Some(input) = input {
        bind(&mut cmd, input, input, false);
    }
    bind(&mut cmd, logs, logs, true);
    cmd.arg("--chdir")
        .arg(if reference { logs } else { candidate });
    // Time and disk limits also cover failed builds and non-terminating checks.
    cmd.args(["--", "timeout", "--kill-after=3", "300", "sh", "-c", script]);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: only system calls with stack-allocated arguments after fork.
        unsafe {
            cmd.pre_exec(|| {
                for (kind, n) in [
                    (libc::RLIMIT_CPU, 300u64),
                    (libc::RLIMIT_AS, 8 << 30),
                    (libc::RLIMIT_FSIZE, 512 << 20),
                ] {
                    let limit = libc::rlimit {
                        rlim_cur: n as _,
                        rlim_max: n as _,
                    };
                    if libc::setrlimit(kind, &limit) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }
    Ok(cmd)
}

pub(crate) fn development(dir: &Path, req_id: &str, language: &str, cpus: u32) -> Result<Command> {
    let mut cmd = base(true, true)?;
    let exe = std::env::current_exe()?;
    bind(&mut cmd, &exe, Path::new("/opt/veriport"), false);
    let root = Path::new("/work");
    let job = root.join("jobs").join(req_id);
    bind(&mut cmd, dir, &job, true);
    cmd.env("VERIPORT_HOME", "/tmp/config")
        .env("VERIPORT_WORKER_ROOT", root)
        .env("CARGO_BUILD_JOBS", cpus.to_string())
        .env("VERIPORT_LANG", language)
        .env("VERIPORT_REFERENCE_DIR", "/opt/reference");
    if std::env::var_os("VERIPORT_REFERENCE_DIR").is_none() {
        cmd.env_remove("VERIPORT_REFERENCE_DIR");
    }
    cmd.arg("--chdir")
        .arg(&job)
        .args(["--", "/opt/veriport", "worker-process", "execute", req_id]);
    Ok(cmd)
}

pub(crate) fn verify_outputs(root: &Path) -> Result<()> {
    fn visit(path: &Path, count: &mut u64) -> Result<()> {
        for item in std::fs::read_dir(path)? {
            let entry = item?;
            let kind = entry.file_type()?;
            *count += 1;
            ensure!(
                *count <= 50000 && (kind.is_dir() || kind.is_file()),
                "unsafe or excessive evaluator output"
            );
            if kind.is_dir() {
                visit(&entry.path(), count)?;
            }
        }
        Ok(())
    }
    visit(root, &mut 0)
}
