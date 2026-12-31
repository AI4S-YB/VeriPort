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
        let (success, text) = self.invoke(dir, args);
        assert_eq!(success, ok, "{args:?}: {text}");
        text
    }
    fn invoke(&self, dir: &Path, args: &[&str]) -> (bool, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_veriport"))
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("VERIPORT_HOME", self.0.join("user"))
            .env("VERIPORT_REFERENCE_DIR", self.0.join("programs"))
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
        (out.status.success(), text)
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
fn preflight_separates_agent_advice_from_worker_and_evaluator_errors() {
    let lab = worker("preflight", "15");
    let ssh = lab.0.join("ssh");
    let source = fs::read_to_string(&ssh).unwrap();
    fs::write(
        &ssh,
        source.replace(
            "exec \"$VP_CLI\" worker",
            "export VERIPORT_WORKER_SANDBOX=invalid\nexec \"$VP_CLI\" worker",
        ),
    )
    .unwrap();
    let check: Value = serde_json::from_str(&lab.run(&["env", "check"], false)).unwrap();
    assert_eq!(check[0]["role"], "authoring");
    assert!(check[0]["detected"]["cargo"].is_null());
    assert!(check[0]["detected"]["reference_tools"].is_null());
    assert!(check[0]["agent_problems"].is_array());
    assert_eq!(check[1]["host"], "build");
    assert_eq!(check[1]["detected"]["worker_sandbox"], "invalid");
    let runtimes = &check[1]["detected"]["reference_tools"];
    assert!(runtimes["python3"].is_boolean() && runtimes["uv"].is_boolean());
    assert!(check[1]["problems"]
        .to_string()
        .contains("unknown worker sandbox policy"));

    fs::write(
        &ssh,
        source.replace(
            "exec \"$VP_CLI\" worker",
            "export VERIPORT_SERVICE=evaluation\nexec \"$VP_CLI\" worker",
        ),
    )
    .unwrap();
    veriport_core::attest::keygen(&lab.0.join("server/evaluator.key")).unwrap();
    lab.write(
        "veriport/evaluator.yaml",
        "public_keys: [wrong]\nssh: another\nremote: demo\nplatform: linux-invalid\n",
    );
    lab.env(&["configure", "local", "--evaluator", "build"]);
    let check: Value = serde_json::from_str(&lab.run(&["env", "check"], false)).unwrap();
    let problems = check[2]["problems"].to_string();
    for expected in [
        "untrusted evaluator public key",
        "review SSH alias",
        "evaluator platform differs",
    ] {
        assert!(problems.contains(expected), "{problems}");
    }
    assert!(!lab.0.join("worker/jobs").exists());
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
fn new_project_inherits_only_the_profile_and_no_grants() {
    let lab = Lab::new("seed");
    lab.env(&["configure", "windows-linux", "--execution", "build"]);
    let current = lab.env(&["preview"]);
    lab.env(&["authorize", current["review"].as_str().unwrap()]);
    let child = lab.root().join("child");
    lab.at(&child, &["init"], true);
    let read = |action: &str| {
        serde_json::from_str::<Value>(&lab.at(&child, &["env", action], true)).unwrap()
    };
    assert_eq!(read("show")["execution"]["ssh"], "build");
    assert_ne!(read("show")["project"], lab.env(&["show"])["project"]);
    assert!(!read("preview")["pending"].as_array().unwrap().is_empty());
    lab.at(&child, &["env", "use", "local"], true);
    lab.at(&child, &["init"], true);
    assert_eq!(read("show")["preset"], "local");
    let hosted = lab.0.join("client");
    fs::create_dir(&hosted).unwrap();
    lab.at(
        &hosted,
        &["env", "configure", "hosted", "--scheduler", "server"],
        true,
    );
    lab.at(&hosted, &["init"], false);
    assert_eq!(fs::read_dir(hosted).unwrap().count(), 0);
}

#[path = "environments/audit.rs"]
mod audit;

#[test]
fn supervise_reports_current_source_without_consuming_the_actor_or_writing_events() {
    let lab = Lab::new("supervise");
    lab.write("veriport/.actor", "123 validator");
    lab.write("tests/acceptance/candidate.yaml", "sources: ['src/**']\n");
    lab.write("src/main.rs", r#"fn main() { let _ = std::fs::read_dir("tests/fixtures"); }"#);
    let events = lab.root().join("veriport/events.jsonl");
    let before = fs::read(&events).ok();
    let inspect = || serde_json::from_str::<Value>(&lab.run(&["supervise", "--json"], true)).unwrap();
    let report = inspect();
    assert_eq!(report["current_evaluation"], false);
    assert_eq!(report["signals"][0]["code"], "test_dependency");
    assert_eq!(report["signals"][0]["action"], "pause");
    assert!(report["signals"][0]["evidence"].as_str().unwrap().contains("src/main.rs:1"));
    lab.write("src/main.rs", "fn main() {}");
    assert_eq!(inspect()["signals"], serde_json::json!([]));
    assert_eq!(fs::read(events).ok(), before);
    assert_eq!(fs::read_to_string(lab.root().join("veriport/.actor")).unwrap(), "123 validator");
}

#[cfg(target_os = "linux")]
#[path = "environments/hosted.rs"]
mod hosted;

#[cfg(target_os = "linux")]
#[path = "environments/restricted.rs"]
mod restricted;

#[cfg(target_os = "linux")]
#[test]
fn f0001_detects_all_four_false_rules_and_preserves_record_order_checks() {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new("f0001");
    let reference = r#"#!/bin/sh
set -eu
awk '{print NR, $1}' "$1/records" > "$2/states.txt"
wc -l < "$1/records"
"#;
    let program = lab.0.join("programs/count-records");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::write(&program, reference).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    lab.write("src/count.sh", reference);
    lab.write("tests/fixtures/records/records", "A\nB\nC\nD\nE\nF\n");
    lab.write(
        "tests/acceptance/candidate.yaml",
        "sources: ['src/**']\nbin: src/count.sh\nbuild: ''\nunit: ''\n",
    );
    lab.run(
        &[
            "capture",
            "--replayable",
            "--input",
            "tests/fixtures/records",
            "--out",
            "tests/oracle/count",
            "--",
            "count-records",
            "{input}",
            "{out}",
        ],
        true,
    );
    let path = "tests/acceptance/cases/f0001.yaml";
    let cases = |selection: &str| {
        let mut text = "cases:\n".to_owned();
        for name in ["one", "two"] {
            text.push_str(&format!(
                r#"  - id: {name}
    input: tests/fixtures/records
    run: sh {{bin}} {{input}} {{out}}
    reference_run: tests/oracle/count/RUN.json
    outputs:
      - {{path: stdout.txt, oracle: tests/oracle/count/stdout.txt}}
      - {{path: states.txt, oracle: tests/oracle/count/states.txt}}
    metamorphic:
      - {{transform: shuffle-lines, file: records, expect: same{selection}}}
      - {{transform: duplicate, file: records, expect: scaled{selection}}}
"#
            ));
        }
        text
    };
    lab.write(path, &cases(""));
    let result: Value = serde_json::from_str(&lab.run(&["validate"], false)).unwrap();
    assert_eq!(result["conflicts"].as_array().unwrap().len(), 4, "{result}");
    assert!(lab.run(&["seal"], false).contains("states.txt"));
    for invalid in [
        ", outputs: []",
        ", outputs: [stdout.txt]",
        ", outputs: [stdout.txt, missing]",
        ", outputs: [stdout.txt, states.txt], reference_outputs: [states.txt]",
    ] {
        lab.write(path, &cases(invalid));
        lab.run(&["validate"], false);
    }
    let transformed = cases(", outputs: [stdout.txt], reference_outputs: [states.txt]");
    // A shell capture runs on the authoring host, but evaluation requires an
    // identified executable when replaying a transformed reference output.
    lab.write("references/legacy.sh", reference);
    lab.run(&[
        "capture", "--input", "tests/fixtures/records", "--out", "tests/oracle/legacy",
        "--", "sh", "references/legacy.sh", "{input}", "{out}",
    ], true);
    lab.write(path, &transformed.replace("tests/oracle/count", "tests/oracle/legacy"));
    let report = lab.run(&["supervise", "--json"], true);
    assert!(report.contains("unreplayable_capture"), "{report}");
    assert!(lab.run(&["validate"], false).contains("--replayable"));
    assert!(lab.run(&["seal"], false).contains("--replayable"));
    lab.write(path, &transformed);
    assert!(!lab.run(&["supervise", "--json"], true).contains("unreplayable_capture"));
    let result: Value = serde_json::from_str(&lab.run(&["validate"], true)).unwrap();
    assert_eq!(result["passed"].as_array().unwrap().len(), 4, "{result}");
    fs::write(&program, "#!/bin/sh\nexit 1\n").unwrap();
    assert!(lab.run(&["validate"], false).contains("unverified"));
    fs::write(&program, reference).unwrap();
    lab.run(&["seal"], true);
    lab.run(&["eval"], true);
    // The original input still passes. Only a transformed per-row state is wrong.
    lab.write("src/count.sh",&format!("{reference}if [ $(wc -l < \"$1/records\") -gt 6 ]; then sed -i '7s/A/X/' \"$2/states.txt\"; fi\n"));
    let bad = lab.run(&["eval"], false);
    assert!(
        bad.contains("states.txt") && bad.contains("duplicate@v2"),
        "{bad}"
    );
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
