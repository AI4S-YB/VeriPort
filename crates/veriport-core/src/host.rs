//! What runs on the authoring host. Optional tools never gate remote builds.
use crate::launch;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn unix_path(path: &str) -> bool {
    let path = path.replace('\\', "/");
    if ["/tmp", "/var/tmp"]
        .iter()
        .any(|base| path == *base || path.strip_prefix(base).is_some_and(|rest| rest.starts_with('/')))
    {
        return true;
    }
    let drive = path.strip_prefix("/mnt/").or_else(|| path.strip_prefix('/'));
    drive.is_some_and(|tail| matches!(tail.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b'/', ..]))
}

/// Only native path arguments and literal file accesses in inline scripts.
/// A shell-only pipeline, a command inside WSL/SSH and a URL containing /tmp
/// can all be valid. This is a portability diagnostic, not a sandbox.
pub(crate) fn ambiguous_path(tool: &str, args: &serde_json::Value) -> bool {
    let field = |key: &str| args.get(key).and_then(|v| v.as_str()).unwrap_or("");
    match tool {
        "Read" | "Write" | "Edit" | "MultiEdit" => unix_path(field("file_path")),
        "NotebookEdit" => unix_path(field("notebook_path")),
        "Glob" | "Grep" => unix_path(field("path")),
        "Bash" | "PowerShell" => {
            let command = field("command");
            if !command.contains('/') {
                return false;
            }
            crate::guard_git::commands(command).iter().any(|words| {
                let program = |word: &str| {
                    word.rsplit(['/', '\\'])
                        .next()
                        .unwrap_or("")
                        .trim_end_matches(".exe")
                        .to_ascii_lowercase()
                };
                let mut tokens = words.iter().skip_while(|word| word.contains('='));
                let Some(first) = tokens.next() else { return false };
                let mut name = program(first);
                if name == "uv" && tokens.next().is_some_and(|word| word == "run") {
                    let Some(interpreter) = tokens.find(|word| matches!(program(word).as_str(), "python" | "python3")) else {
                        return false;
                    };
                    name = program(interpreter);
                }
                let flag = match name.as_str() {
                    "python" | "python3" | "py" => "-c",
                    "node" => "-e",
                    _ => return false,
                };
                let Some(script) = tokens.skip_while(|word| *word != flag).nth(1) else {
                    return false;
                };
                ["open(", "Path(", "readFileSync(", "writeFileSync("].iter().any(|call| {
                    script.match_indices(call).any(|(index, _)| {
                        let literal = script[index + call.len()..].trim_start();
                        let Some(quote @ ('\'' | '"')) = literal.chars().next() else {
                            return false;
                        };
                        literal[1..].split_once(quote).is_some_and(|(path, _)| unix_path(path))
                    })
                })
            })
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Default)]
pub struct HostTools {
    python: Option<(&'static str, PathBuf)>,
    uv: Option<PathBuf>,
    wsl: bool,
    sh: bool,
    proxy: bool,
}

/// Optional reference runtimes on an execution host. Do not send local paths
/// or environment variables across the worker connection.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct ReferenceTools {
    pub python3: bool,
    pub uv: bool,
}

impl ReferenceTools {
    pub(crate) fn detect(linker: bool) -> Self {
        let tools = HostTools::runtimes(linker);
        Self {
            python3: tools.python.is_some(),
            uv: tools.uv.is_some(),
        }
    }
}

// Do not trigger an install via the Windows Store or Apple's developer tools stub.
fn python_candidate(path: &Path, windows: bool, apple_stub: bool) -> bool {
    let store = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name.eq_ignore_ascii_case("WindowsApps"));
    !(windows && store || apple_stub && path == Path::new("/usr/bin/python3"))
}

// Probe actual executables with no shell, interactive input or project imports.
// A broken launcher must not leave Setup waiting forever.
fn works(path: &Path, args: &[&str]) -> bool {
    let mut command = crate::background_command(path);
    let list_wsl = args == ["--list", "--quiet"];
    command.args(args).stdin(Stdio::null()).stderr(Stdio::null());
    command.stdout(if list_wsl { Stdio::piped() } else { Stdio::null() });
    let Ok(mut child) = command.spawn() else { return false };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        match child.try_wait() {
            Ok(Some(status)) => {
                // Some WSL versions print an empty UTF-16 list with status 0.
                return status.success()
                    && (!list_wsl
                        || child
                            .wait_with_output()
                            .is_ok_and(|out| out.stdout.iter().any(|b| !matches!(b, 0 | 0xff | 0xfe) && !b.is_ascii_whitespace())));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

fn configured(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|s| !s.is_empty())
}

fn proxy_set() -> bool {
    ["http_proxy", "HTTP_PROXY", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]
        .into_iter()
        .any(configured)
}

// Child processes already inherit the parent's environment. Unix curl only
// accepts lowercase http_proxy. Never replace an explicit value or turn a CGI
// Proxy header into a proxy setting.
pub(crate) fn inherit_proxy(command: &mut Command) {
    if !proxy_set() {
        return;
    }
    proxy_defaults(command, |name| std::env::var_os(name));
}

fn proxy_defaults(command: &mut Command, get: impl Fn(&str) -> Option<std::ffi::OsString>) {
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
        if name == "HTTP_PROXY" && get("REQUEST_METHOD").is_some() {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if let Some(value) = get(name) {
            if get(&lower).is_none() {
                command.env(lower, value);
            }
        }
    }
    if get("NO_PROXY").is_none() && get("no_proxy").is_none() {
        command.env("NO_PROXY", "localhost,127.0.0.1,::1");
        #[cfg(unix)]
        command.env("no_proxy", "localhost,127.0.0.1,::1");
    }
}

fn platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" if configured("WSL_DISTRO_NAME") || configured("WSL_INTEROP") => "Linux (WSL)",
        "linux" => "Linux",
        other => other,
    }
}

impl HostTools {
    fn runtimes(linker: bool) -> Self {
        let names = if cfg!(windows) {
            ["python", "python3"]
        } else {
            ["python3", "python"]
        };
        let python = names.into_iter().find_map(|name| {
            let path = launch::which(name)?;
            if !python_candidate(&path, cfg!(windows), cfg!(target_os = "macos") && !linker) {
                return None;
            }
            works(&path, &["-I", "-S", "-c", "import sys; sys.exit(sys.version_info.major != 3)"]).then_some((name, path))
        });
        let uv = launch::which("uv").filter(|path| works(path, &["--version"]));
        Self {
            python,
            uv,
            ..Self::default()
        }
    }

    pub(crate) fn detect(linker: bool) -> Self {
        // Listing distributions does not start a VM. An installed wsl.exe alone is insufficient.
        let wsl = cfg!(windows)
            && std::env::var_os("SystemRoot")
                .map(|root| PathBuf::from(root).join("System32/wsl.exe"))
                .is_some_and(|exe| exe.is_file() && works(&exe, &["--list", "--quiet"]));
        Self {
            wsl,
            sh: crate::local_sh().is_some(),
            proxy: proxy_set(),
            ..Self::runtimes(linker)
        }
    }

    pub(crate) fn paths(&self) -> impl Iterator<Item = &Path> {
        self.python
            .iter()
            .map(|(_, path)| path)
            .chain(self.uv.iter())
            .filter_map(|path| path.parent())
    }

    pub fn summary(&self) -> String {
        let missing = t!("not detected", "未检测到");
        let python = self.python.as_ref().map_or(missing, |(name, _)| *name);
        let mut parts = vec![
            format!("{} {}", platform(), std::env::consts::ARCH),
            if self.sh { "sh".into() } else { format!("sh · {missing}") },
            format!("Python 3 · {python}"),
            if self.uv.is_some() {
                "uv".into()
            } else {
                format!("uv · {missing}")
            },
        ];
        if cfg!(windows) {
            parts.push(if self.wsl {
                t!("WSL listed", "已检测到 WSL").into()
            } else {
                format!("WSL · {missing}")
            });
        }
        parts.push(
            if self.proxy {
                t!("Proxy inherited", "继承代理环境变量")
            } else {
                t!("No proxy variables", "未设置代理环境变量")
            }
            .into(),
        );
        parts.join("  |  ")
    }

    // Only fixed labels enter the prompt. Never include proxy values, paths, host
    // aliases, or output supplied by executables in the system instructions.
    pub(crate) fn guide(&self, workdir: &Path) -> String {
        let remote = crate::environment::route(workdir)
            .ok()
            .is_some_and(|route| route.execution.is_some());
        self.instructions(platform(), remote)
    }

    fn instructions(&self, os: &str, remote: bool) -> String {
        let arch = std::env::consts::ARCH;
        let mut guide = format!("Authoring host: {os} {arch}. Direct shell and file tools run here. ");
        if !self.sh {
            guide.push_str("A local POSIX shell was not detected. ");
        }
        if remote {
            guide.push_str("A Linux worker is selected for this workspace. Use the project's routed VeriPort jobs for builds, tests, reference capture and evaluation. ");
        }
        guide.push_str("Check the project's own route with veriport env show before execution. Use project-relative paths across tools. Create target/veriport-tmp for disposable files, never for evidence. ");
        match os {
            "Windows" => {
                guide.push_str("Git Bash /tmp, WSL /tmp and native Windows file tools or Python do not share paths. Avoid /tmp, /mnt/c and /c/... in native tools. Use .venv/Scripts/python.exe for native venvs. ");
                if self.wsl {
                    guide.push_str("WSL was detected. For Linux-only dependencies prefer a configured Linux worker or a separate WSL checkout with its own venv. Never run two project writers on the same directory. ");
                } else {
                    guide.push_str("WSL was not confirmed. Use a configured Linux worker for Linux-only dependencies. ");
                }
            }
            "macOS" => guide.push_str("Use BSD-compatible utilities on macOS. Do not assume GNU sed, readlink -f, perf or Linux wheels. "),
            "Linux (WSL)" => {
                guide.push_str("Prefer the WSL filesystem under home for builds. Keep Linux and Windows virtual environments separate. ")
            }
            _ => guide.push_str("Check the installed shell and distribution before using distro-specific tools. "),
        }
        if let Some((name, _)) = self.python {
            guide.push_str(&format!("Python 3 passed the probe as {name}. "));
        } else {
            guide.push_str("No working Python 3 command was confirmed. ");
        }
        if self.uv.is_some() {
            guide.push_str("uv is available. Use uv run --no-project python for standalone scripts when needed. ");
        }
        guide.push_str("Check dependency and wheel compatibility on the execution host first. Do not install globally or change routing, grants or isolation. ");
        if self.proxy {
            guide.push_str("Proxy variables are inherited on this host. Do not print them or copy them to other hosts. ");
        }
        guide
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn windows_paths_respect_drive_names_and_shell_boundaries() {
        for path in ["/tmp/data", "/var/tmp", r"\tmp\file.json", "/mnt/d/f", "/c/a b"] {
            assert!(ambiguous_path("Read", &json!({"file_path": path})), "{path}");
            assert!(ambiguous_path("Glob", &json!({"path": path})));
        }
        for path in [
            "target/veriport-tmp/data",
            "/tmp2/a",
            "C:/tmp/data",
            r"D:\tmp\data",
            r"\\server\tmp\data",
            "x/tmp/a",
        ] {
            assert!(!ambiguous_path("Edit", &json!({"file_path": path})), "{path}");
        }
        let bad = |command: &str| ambiguous_path("Bash", &json!({"command": command}));
        assert!(bad(r#"cd work && .venv/Scripts/python.exe -c "print(Path('/mnt/c/d'))""#));
        assert!(bad(r#"node -e "fs.readFileSync('/tmp/test')""#));
        assert!(!bad(r#"wsl.exe bash -lc "python -c \"open('/tmp/test')\"""#));
        assert!(!bad(r#"ssh worker python -c "open('/tmp/test')""#));
        assert!(!bad("curl https://example.org/tmp/file > /tmp/file && cat /tmp/file"));
        assert!(!bad(r#"python -c "print('see /tmp/test')""#));
        assert!(!bad(r#"python -c "open('C:/tmp/a')""#));
    }

    #[test]
    fn probes_skip_store_and_developer_tool_placeholders() {
        assert!(!python_candidate(Path::new("Local/Microsoft/WindowsApps/python.exe"), true, false));
        assert!(python_candidate(Path::new("Python312/python.exe"), true, false));
        assert!(!python_candidate(Path::new("/usr/bin/python3"), false, true));
        assert!(python_candidate(Path::new("/opt/homebrew/bin/python3"), false, true));
    }

    #[test]
    fn host_guidance_is_specific_and_has_no_private_paths() {
        let tools = HostTools {
            uv: Some("SECRET/uv".into()),
            wsl: true,
            sh: true,
            proxy: true,
            python: Some(("python3", "SECRET/python3".into())),
        };
        let windows = tools.instructions("Windows", true);
        assert!(windows.contains("Git Bash") && windows.contains("Linux worker") && windows.contains("WSL was detected"));
        assert!(windows.contains("python3") && windows.contains("uv run") && windows.contains("Proxy variables"));
        assert!(!windows.contains("SECRET") && !tools.summary().contains("SECRET"));
        assert!(tools.instructions("macOS", false).contains("BSD"));
        assert!(tools.instructions("Linux (WSL)", false).contains("WSL filesystem"));
        let linux = HostTools::default().instructions("Linux", false);
        assert!(!linux.contains("Windows") && !linux.contains("uv run"));
        assert!(linux.contains("No working Python"));
    }

    #[test]
    fn proxy_compatibility_preserves_overrides_and_ignores_cgi_headers() {
        let additions = |env: &[(&str, &str)]| {
            let mut cmd = Command::new("agent");
            proxy_defaults(&mut cmd, |name| env.iter().find(|(key, _)| *key == name).map(|(_, v)| (*v).into()));
            cmd.get_envs()
                .map(|(k, v)| (k.to_str().unwrap().to_owned(), v.unwrap().to_str().unwrap().to_owned()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let env = additions(&[("HTTPS_PROXY", "test"), ("HTTP_PROXY", "other")]);
        assert_eq!(env["https_proxy"], "test");
        assert_eq!(env["http_proxy"], "other");
        assert!(env["NO_PROXY"].contains("127.0.0.1"));
        let env = additions(&[
            ("HTTP_PROXY", "header"),
            ("REQUEST_METHOD", "GET"),
            ("HTTPS_PROXY", "a"),
            ("https_proxy", "b"),
            ("no_proxy", "custom"),
        ]);
        assert!(env.is_empty());
    }
}
