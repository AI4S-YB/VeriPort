//! Real scheduler process with a test-only SSH transport. Every request uses
//! a separate, short-lived CLI. The server must remain useful between calls.
use super::{fs, Command, Lab, Path, PathBuf, Value};
use std::{
    os::unix::fs::PermissionsExt,
    process::{Child, Stdio},
    time::{Duration, Instant},
};

struct Service {
    child: Child,
}
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn client(lab: &Lab, name: &str) -> PathBuf {
    let client = lab.0.join(name);
    fs::create_dir(&client).unwrap();
    lab.at(
        &client,
        &["env", "configure", "hosted", "--scheduler", "lab"],
        true,
    );
    client
}
fn start(lab: &Lab) -> Service {
    let root = lab.0.join("worker");
    let admin = root.join("scheduler");
    let mut service = Service {
        child: Command::new(env!("CARGO_BIN_EXE_veriport"))
            .args(["hosted", "serve"])
            .current_dir(&lab.0)
            .env("VP_TEST", &lab.0)
            .env("VERIPORT_SERVICE", "scheduler")
            .env("VERIPORT_WORKER_ROOT", root)
            .env("VERIPORT_SCHEDULER_PROJECT", lab.root())
            .env("VERIPORT_HOME", lab.0.join("server"))
            .env("VERIPORT_LANG", "en")
            .env_remove("VERIPORT_SCHEDULER_PORT")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    };
    let start = Instant::now();
    loop {
        if fs::read_to_string(admin.join("pid")).unwrap_or_default()
            == service.child.id().to_string()
        {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(service.child.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(25));
    }
    service
}
fn fixture() -> Lab {
    let lab = Lab::new("host");
    let path = lab.0.join("ssh");
    fs::create_dir_all(lab.0.join("server")).unwrap();
    fs::write(
        lab.0.join("server/connection.json"),
        r#"{"base_url":"http://127.0.0.1:9"}"#,
    )
    .unwrap();
    fs::write(
        &path,
        r#"#!/bin/sh
set -eu
case "$*" in
  *StrictHostKeyChecking=yes*"-- lab veriport worker") ;;
  *) exit 44;;
esac
export VERIPORT_WORKER_ROOT="$VP_TEST/worker" VERIPORT_SERVICE=scheduler
export VERIPORT_SCHEDULER_PROJECT="$VP_TEST/demo" VERIPORT_HOME="$VP_TEST/server"
export VERIPORT_SCHEDULER_MANAGED=1
if test -f "$VP_TEST/drop"; then
    rm "$VP_TEST/drop"
    "$VP_CLI" worker > /dev/null
    exit 255
fi
exec "$VP_CLI" worker
"#,
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    lab.write(
        "tests/acceptance/candidate.yaml",
        r#"sources: ["src/**", "Cargo.toml"]
build: 'echo build >> "$VP_TEST/calls"; echo build-ok'
unit: 'echo test >> "$VP_TEST/calls"; echo test-ok'
"#,
    );
    lab
}

fn json(lab: &Lab, dir: &Path, args: &[&str]) -> Value {
    let out = lab.at(dir, args, true);
    let mut decoder = serde_json::Deserializer::from_str(&out).into_iter::<Value>();
    decoder.next().unwrap().unwrap()
}
fn phase(lab: &Lab, dir: &Path, id: &str, expected: &str) -> Value {
    let begin = Instant::now();
    loop {
        let (ok, text) = lab.invoke(dir, &["hosted", "status", id]);
        let job: Value = serde_json::from_str(&text).unwrap_or_else(|_| panic!("{text}"));
        if job["phase"] == expected {
            assert_eq!(
                ok,
                !matches!(expected, "unknown" | "stale" | "cancelled" | "failed")
            );
            return job;
        }
        assert!(
            begin.elapsed() < Duration::from_secs(12),
            "{id} expected {expected}, got {job}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn review(lab: &Lab, dir: &Path) {
    let preview = json(lab, dir, &["env", "preview", "--for", "hosted"]);
    assert!(preview["files"]["src/main.rs"].is_object());
    lab.at(
        dir,
        &[
            "env",
            "authorize",
            preview["review"].as_str().unwrap(),
            "--for",
            "hosted",
        ],
        true,
    );
}

#[test]
fn scheduling_waits_for_a_brief_queue_lock_without_replaying_the_request() {
    let lab = fixture();
    let dir = client(&lab, "client");
    let _service = start(&lab);
    let path = lab.0.join("worker/scheduler/enqueue.lock");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap();
    lock.lock().unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        drop(lock);
    });
    let args = [
        "hosted", "schedule", "--id", "contended-01", "--steps", "test",
    ];
    let first = json(&lab, &dir, &args);
    release.join().unwrap();
    phase(&lab, &dir, "contended-01", "completed");
    assert_eq!(json(&lab, &dir, &args)["created"], first["created"]);
    assert_eq!(fs::read_to_string(lab.0.join("calls")).unwrap(), "test\n");

    let held = fs::File::open(lab.0.join("worker/scheduler/enqueue.lock")).unwrap();
    held.lock().unwrap();
    let busy = lab.at(&dir, &["hosted", "schedule", "--id", "blocked-01"], false);
    assert!(busy.contains("the scheduler is busy"), "{busy}");
    assert!(!lab.0.join("worker/scheduler/queue/blocked-01.json").exists());
}

#[test]
fn offline_steps_decisions_idempotency_cancellation_and_restart() {
    let lab = fixture();
    let dir = client(&lab, "client");
    let service = start(&lab);
    lab.run(&["raise", "synthetic question"], true);
    let schedule = |id, question: bool| {
        let mut args = vec!["hosted", "schedule", "--id", id];
        if question {
            args.extend(["--after-question", "Q1"]);
        }
        json(&lab, &dir, &args)
    };
    schedule("waiting-01", true);
    phase(&lab, &dir, "waiting-01", "waiting");
    let first = schedule("unrelated-01", false);
    let done = phase(&lab, &dir, "unrelated-01", "completed");
    assert_eq!(done["completed"], 2);
    assert!(done["logs"][1].as_str().unwrap().contains("test-ok"));
    assert_eq!(schedule("unrelated-01", false)["created"], first["created"]);
    assert!(lab
        .at(
            &dir,
            &[
                "hosted",
                "schedule",
                "--id",
                "unrelated-01",
                "--steps",
                "test"
            ],
            false
        )
        .contains("different inputs"));
    schedule("cancelled-01", true);
    lab.at(&dir, &["hosted", "cancel", "cancelled-01"], true);
    assert_eq!(
        phase(&lab, &dir, "cancelled-01", "cancelled")["completed"],
        0
    );
    assert_eq!(
        fs::read_to_string(lab.0.join("calls")).unwrap(),
        "build\ntest\n"
    );

    drop(service);
    // Simulate the exact journal left by an interrupted dispatch. No
    // active marker is supplied, forcing recovery from the durable record.
    let mut interrupted = done;
    interrupted["id"] = "orphaned-01".into();
    interrupted["phase"] = "running".into();
    interrupted["completed"] = 0.into();
    fs::write(
        lab.0.join("worker/scheduler/queue/orphaned-01.json"),
        interrupted.to_string(),
    )
    .unwrap();
    let _service = start(&lab);
    phase(&lab, &dir, "orphaned-01", "unknown");
    assert_eq!(schedule("unrelated-01", false)["phase"], "completed");
    lab.run(
        &["decide", "Q1", "--decision", "ok", "--by", "fixture"],
        true,
    );
    phase(&lab, &dir, "waiting-01", "completed");
    assert_eq!(
        fs::read_to_string(lab.0.join("calls")).unwrap(),
        "build\ntest\nbuild\ntest\n"
    );
    let listing = json(&lab, &dir, &["hosted", "list"]);
    assert!(listing
        .as_array()
        .unwrap()
        .iter()
        .all(|job| job["logs"] == serde_json::json!([])));
}

#[test]
fn changed_question_or_source_cannot_release_an_old_job() {
    let lab = fixture();
    let dir = client(&lab, "client");
    let _service = start(&lab);
    lab.run(&["raise", "original question"], true);
    lab.at(
        &dir,
        &[
            "hosted",
            "schedule",
            "--id",
            "question-01",
            "--after-question",
            "Q1",
        ],
        true,
    );
    phase(&lab, &dir, "question-01", "waiting");
    let file = lab.root().join("decisions/queue.md");
    let original = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        original.replace("original question", "different question"),
    )
    .unwrap();
    phase(&lab, &dir, "question-01", "stale");
    let repeat = |id: &str| {
        let out = lab.at(
            &dir,
            &["hosted", "schedule", "--id", id, "--after-question", "Q1"],
            false,
        );
        assert!(out.contains("different inputs"), "{out}");
    };
    repeat("question-01");
    lab.at(
        &dir,
        &[
            "hosted",
            "schedule",
            "--id",
            "changed-01",
            "--after-question",
            "Q1",
        ],
        true,
    );
    phase(&lab, &dir, "changed-01", "waiting");
    lab.write("src/main.rs", "fn main(){println!(\"updated\");}");
    lab.run(
        &["decide", "Q1", "--decision", "ok", "--by", "fixture"],
        true,
    );
    phase(&lab, &dir, "changed-01", "stale");
    repeat("changed-01");
    assert!(!lab.0.join("calls").exists());
}

#[test]
fn source_only_handoff_lost_receipt_deletions_and_two_writers() {
    let lab = fixture();
    lab.write("holdout/private", "secret");
    lab.write("target/private", "omitted");
    let a = client(&lab, "first");
    let b = client(&lab, "second");
    for dir in [&a, &b] {
        lab.at(dir, &["hosted", "checkout"], true);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
        assert!(dir.join("src/main.rs").is_file());
        assert!(!dir.join("veriport").exists());
        assert!(!dir.join("holdout").exists());
    }
    fs::write(a.join("src/main.rs"), "// A").unwrap();
    fs::write(b.join("src/main.rs"), "// B").unwrap();
    assert!(lab
        .at(&a, &["hosted", "push"], false)
        .contains("permission"));
    review(&lab, &a);
    review(&lab, &b);
    fs::write(lab.0.join("drop"), "").unwrap();
    lab.at(&a, &["hosted", "push"], false);
    lab.at(&a, &["hosted", "push"], true);
    assert!(lab
        .at(&b, &["hosted", "push"], false)
        .contains("src/main.rs"));
    assert!(lab
        .at(&b, &["hosted", "checkout"], false)
        .contains("local changes"));
    assert_eq!(fs::read_to_string(b.join("src/main.rs")).unwrap(), "// B");
    assert_eq!(
        fs::read_to_string(lab.root().join("src/main.rs")).unwrap(),
        "// A"
    );

    fs::write(a.join("src/new.rs"), "// new").unwrap();
    lab.at(&a, &["hosted", "push"], false);
    review(&lab, &a);
    lab.at(&a, &["hosted", "push"], true);
    fs::remove_file(a.join("src/new.rs")).unwrap();
    let preview = json(&lab, &a, &["env", "preview", "--for", "hosted"]);
    assert_eq!(preview["removed"], serde_json::json!(["src/new.rs"]));
    lab.at(&a, &["hosted", "push"], false);
    assert!(lab.root().join("src/new.rs").exists());
    lab.at(&a, &["hosted", "push", "--delete"], true);
    assert!(!lab.root().join("src/new.rs").exists());
    assert_eq!(
        fs::read_to_string(lab.root().join("holdout/private")).unwrap(),
        "secret"
    );
}
