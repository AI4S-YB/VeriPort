use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Lab(PathBuf);
impl Lab {
    fn new(name: &str) -> Self {
        let temp = std::env::temp_dir().join(format!(
            "vp-env-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&temp).unwrap();
        let lab = Self(temp);
        lab.run(&["init", "--request", "test"], true);
        lab.write("src/main.rs", "fn main() {}");
        lab.write("Cargo.toml", "[package]\nname='demo'\nversion='0.1.0'\n");
        lab
    }
    fn root(&self) -> PathBuf {
        self.0.join("demo")
    }
    fn write(&self, path: &str, bytes: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    fn run(&self, args: &[&str], ok: bool) -> String {
        self.at(&self.root(), args, ok)
    }
    fn at(&self, dir: &Path, args: &[&str], ok: bool) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_veriport"))
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("VERIPORT_HOME", self.0.join("user"))
            .env(
                "PATH",
                std::env::join_paths(std::iter::once(self.0.clone()).chain(std::env::split_paths(
                    &std::env::var_os("PATH").unwrap_or_default(),
                )))
                .unwrap(),
            )
            .env("VP_CLI", env!("CARGO_BIN_EXE_veriport"))
            .env("VP_TEST", &self.0)
            .env("VERIPORT_LANG", "en")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.success(), ok, "{args:?}: {text}");
        text
    }
    fn env(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.run(&[&["env"][..], args].concat(), true)).unwrap()
    }
}
#[cfg(target_os = "linux")]
fn worker(name: &str, timeout: &str) -> Lab {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new(name);
    let path = lab.0.join("ssh");
    fs::write(
        &path,
        r#"#!/bin/sh
set -eu
case "$*" in
  *StrictHostKeyChecking=yes*"-- build veriport worker") ;;
  *) exit 44;;
esac
export VERIPORT_WORKER_ROOT="$VP_TEST/worker"
export VERIPORT_HOME="$VP_TEST/server"
if test -f "$VP_TEST/drop"; then
    rm "$VP_TEST/drop"
    "$VP_CLI" worker > /dev/null
    exit 255
fi
exec "$VP_CLI" worker
"#,
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    lab.env(&[
        "configure",
        "windows-linux",
        "--execution",
        "build",
        "--timeout",
        timeout,
    ]);
    lab.write(
        "tests/acceptance/candidate.yaml",
        "build: 'echo called >> \"$VP_TEST/called\"; sleep 0.2; echo ok'\n",
    );
    let p = lab.env(&["preview"]);
    lab.env(&["authorize", p["review"].as_str().unwrap()]);
    lab
}

#[test]
#[cfg(target_os = "linux")]
fn reconnects_after_lost_receipt_without_duplicate_or_stale_success() {
    let lab = worker("disconnect", "20");
    fs::write(lab.0.join("drop"), "").unwrap();
    let submit = ["build", "--detach", "--id", "lost-receipt"];
    assert!(lab.run(&submit, false).contains("unknown"));
    let status = ["jobs", "status", "lost-receipt", "--wait"];
    assert!(lab.run(&status, true).contains("completed"));
    assert!(lab.run(&submit, true).contains("completed"));
    assert_eq!(
        fs::read_to_string(lab.0.join("called")).unwrap(),
        "called\n"
    );
    lab.write("src/main.rs", "fn main() { }");
    assert!(lab.run(&submit, false).contains("different request"));
    assert!(lab.run(&status, false).contains("stale"));
}

#[test]
#[cfg(target_os = "linux")]
fn timeout_and_cancel_are_recorded_by_the_worker() {
    let lab = worker("timeout", "2");
    lab.write("tests/acceptance/candidate.yaml", "build: 'sleep 12'\n");
    lab.run(&["build", "--detach", "--id", "deadline"], true);
    assert!(lab
        .run(&["jobs", "status", "deadline", "--wait"], false)
        .contains("timed out"));
    lab.run(&["build", "--detach", "--id", "stop-request"], true);
    assert!(lab
        .run(&["jobs", "cancel", "stop-request"], true)
        .contains("cancelled"));
    assert!(lab
        .run(&["jobs", "status", "stop-request"], true)
        .contains("cancelled"));
}

#[test]
fn pi_and_claude_validation_hooks_release_on_return_and_failure() {
    use std::io::Write;
    use std::process::Stdio;
    let lab = Lab::new("lease");
    let invoke = |tool: &str, call: &str, event: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_veriport"))
            .arg("guard")
            .env("VERIPORT_HOME", lab.0.join("user"))
            .env("VERIPORT_LANG", "en")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let message = serde_json::json!({"tool_name":tool,"tool_use_id":call,"hook_event_name":event,
            "cwd":lab.root(),"tool_input":{"subagent_type":"veriport:validator","description":"M1 prepare cases"}});
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&message).unwrap())
            .unwrap();
        child.wait().unwrap().code().unwrap()
    };
    for tool in ["Agent", "Task"] {
        assert_eq!(invoke(tool, "first", "PreToolUse"), 0);
        assert_eq!(invoke(tool, "second", "PreToolUse"), 2);
        assert_eq!(invoke(tool, "second", "PostToolUseFailure"), 0);
        assert_eq!(invoke(tool, "second", "PreToolUse"), 2);
        assert_eq!(invoke(tool, "first", "PostToolUseFailure"), 0);
        assert_eq!(invoke(tool, "second", "PreToolUse"), 0);
        assert_eq!(invoke(tool, "second", "PostToolUse"), 0);
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn grants_are_scoped_to_project_host_role_and_reviewed_paths() {
    let lab = Lab::new("grant");
    assert_eq!(lab.env(&["show"])["preset"], "local");
    lab.run(
        &[
            "env",
            "configure",
            "windows-linux",
            "--execution",
            "-oProxyCommand=x",
        ],
        false,
    );
    lab.run(
        &[
            "env",
            "configure",
            "windows-linux",
            "--execution",
            "host;printenv",
        ],
        false,
    );
    lab.env(&["configure", "windows-linux", "--execution", "build"]);
    lab.write("holdout/secret", "secret");
    lab.write("target/big", "ignored");
    lab.write("src/模块 文件.rs", "// test");
    let first = lab.env(&["preview"]);
    let initial = first["files"].as_object().unwrap();
    for path in [
        "Cargo.toml",
        "src/main.rs",
        "src/模块 文件.rs",
        "vendor/veriport-trace/src/lib.rs",
    ] {
        assert!(initial.contains_key(path));
    }
    assert!(initial
        .keys()
        .all(|p| !p.starts_with("target/") && !p.starts_with("holdout/")));
    assert!(!first.to_string().contains("secret"));
    lab.write("src/main.rs", "fn main() { }");
    assert!(lab
        .run(
            &["env", "authorize", first["review"].as_str().unwrap()],
            false
        )
        .contains("changed"));
    let current = lab.env(&["preview"]);
    lab.env(&["authorize", current["review"].as_str().unwrap()]);
    assert_eq!(lab.env(&["preview"])["pending"], serde_json::json!([]));
    lab.write("src/more.rs", "// new");
    assert_eq!(
        lab.env(&["preview"])["pending"],
        serde_json::json!(["src/more.rs"])
    );
    lab.env(&["configure", "windows-linux", "--execution", "other"]);
    assert_eq!(
        lab.env(&["preview"])["pending"].as_array().unwrap().len(),
        initial.len() + 1
    );
    lab.env(&["configure", "hosted", "--scheduler", "lab"]);
    lab.run(&["env", "preview"], false);
    lab.env(&["use", "local"]);
    lab.run(&["env", "preview"], false);
}

#[test]
fn omitted_unit_entry_fixture_and_path_dependency_are_visible() {
    let lab = Lab::new("manifest");
    lab.env(&["configure", "windows-linux", "--execution", "build"]);
    lab.write("Cargo.toml","[package]\nname='demo'\nversion='0.1.0'\n[[test]]\nname='m1'\npath='tests/unit/m1.rs'\n[dependencies]\nother={path='libs/other'}\n");
    lab.write("tests/unit/m1.rs", "// unit");
    lab.write(
        "tests/acceptance/candidate.yaml",
        "sources: [Cargo.toml, 'src/**']\n",
    );
    let report = lab.run(&["env", "preview"], false);
    assert!(
        report.contains("tests/unit/m1.rs") && report.contains("libs/other/Cargo.toml"),
        "{report}"
    );
    lab.write(
        "libs/other/Cargo.toml",
        "[package]\nname='other'\nversion='0.1.0'\n",
    );
    lab.write(
        "tests/acceptance/candidate.yaml",
        "build_inputs: ['libs/**']\nunit_fixtures: [tests/fixtures/m1]\n",
    );
    assert!(lab.run(&["env", "preview"], false).contains("fixtures/m1"));
    lab.write("tests/fixtures/m1/file.txt", "public");
    assert!(lab.env(&["preview"])["files"]["tests/fixtures/m1/file.txt"].is_object());
    lab.write("src/credentials.pem", "private");
    assert!(lab.run(&["env", "preview"], false).contains("private"));
}

#[cfg(unix)]
#[test]
fn refuse_case_aliases_links_and_escape() {
    let lab = Lab::new("collision");
    lab.env(&["configure", "windows-linux", "--execution", "build"]);
    lab.write("src/Main.rs", "duplicate");
    assert!(lab.run(&["env", "preview"], false).contains("collision"));
    fs::remove_file(lab.root().join("src/Main.rs")).unwrap();
    lab.write(
        "tests/acceptance/candidate.yaml",
        "unit_fixtures: [tests/fixtures/link]\n",
    );
    std::os::unix::fs::symlink(lab.0.join("user"), lab.root().join("tests/fixtures/link")).unwrap();
    assert!(lab.run(&["env", "preview"], false).contains("link"));
    lab.write(
        "tests/acceptance/candidate.yaml",
        "unit_fixtures: [tests/fixtures/../../holdout]\n",
    );
    lab.run(&["env", "preview"], false);
}
