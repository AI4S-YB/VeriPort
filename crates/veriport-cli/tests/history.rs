//! 命令自己存快照；没有 git 时照样做完该做的事。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const VERIPORT: &str = env!("CARGO_BIN_EXE_veriport");
/// 批准契约之前要先有这份评估。
const WORTH: [&str; 10] = ["worth", "set", "--maintenance", "abandoned", "--maintenance-evidence", "x", "--efficiency", "low", "--efficiency-evidence", "x"];

fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veriport-history-cli-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 运行一条命令，返回状态码、标准输出和标准错误。
fn veriport(dir: &Path, git: Option<&str>, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(VERIPORT);
    command.arg("-C").arg(dir).args(args).env("VERIPORT_LANG", "en").env("VERIPORT_HOME", dir.join("target/test-home")).env_remove("VERIPORT_GIT");
    if let Some(git) = git {
        command.env("VERIPORT_GIT", git);
    }
    let output = command.output().unwrap();
    (output.status.code().unwrap(), String::from_utf8_lossy(&output.stdout).into(), String::from_utf8_lossy(&output.stderr).into())
}

fn write(dir: &Path, rel: &str, text: &str) {
    fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
    fs::write(dir.join(rel), text).unwrap();
}

/// 参考软件是“把每行转成大写”，实现是 `src/tool.sh`。
fn fill(dir: &Path) {
    let contract = fs::read_to_string(dir.join("veriport/contract.yaml")).unwrap();
    write(dir, "veriport/contract.yaml", &contract.replacen("  name: \"\"", "  name: upper", 1));
    write(dir, "veriport/milestones.yaml", "milestones:\n  - id: M1\n    title: upper\n    oracle: output\n    acceptance: m1\n");
    write(dir, "tests/fixtures/c1/in.txt", "alpha\nbeta\n");
    write(dir, "tests/oracle/c1/out.txt", "ALPHA\nBETA\n");
    write(dir, "tests/acceptance/candidate.yaml", "sources: [\"src/**\"]\nbuild: \"\"\nunit: \"\"\nbin: src/tool.sh\n");
    write(dir, "tests/acceptance/cases/m1.yaml", "cases:\n  - id: c1\n    milestone: M1\n    input: tests/fixtures/c1\n    run: \"sh {bin} {input} {out}\"\n    outputs:\n      - { path: out.txt, oracle: tests/oracle/c1/out.txt }\n");
    write(dir, "src/tool.sh", "tr a-z A-Z < \"$1/in.txt\" > \"$2/out.txt\"\n");
}

/// 快照的编号和说明，新的在前。
fn listed(dir: &Path) -> Vec<(String, String)> {
    let (code, out, err) = veriport(dir, None, &["history"]);
    assert_eq!(code, 0, "{err}");
    out.lines().filter(|line| line.get(..8).is_some_and(|id| id.bytes().all(|byte| byte.is_ascii_hexdigit()))).map(|line| (line[..8].to_string(), line.splitn(3, "  ").nth(2).unwrap().to_string())).collect()
}

#[cfg(unix)]
#[test]
fn commands_take_snapshots_and_the_researcher_can_go_back() {
    let dir = empty_dir("flow");
    let ok = |args: &[&str]| {
        let (code, out, err) = veriport(&dir, None, args);
        assert_eq!(code, 0, "{args:?}: {out}{err}");
        out
    };
    ok(&["init", "--request", "rewrite upper"]);
    fill(&dir);
    ok(&WORTH);
    ok(&["approve", "--by", "tester"]);
    assert!(ok(&["eval"]).contains("Snapshot: "));
    ok(&["milestone", "M1", "in_progress"]);
    ok(&["milestone", "M1", "passed"]);
    write(&dir, "src/tool.sh", "cat \"$1/in.txt\" > \"$2/out.txt\"\n");
    write(&dir, "decisions/D-1.md", "why\n");
    assert!(ok(&["history", "--changes"]).contains("M src/tool.sh  +1 −1"));
    let (code, broken, _) = veriport(&dir, None, &["eval"]);
    assert_eq!(code, 1);
    assert!(broken.contains("Checks that passed before and fail now") && broken.contains("what changed: git diff "), "{broken}");
    let again = ok(&["history", "--regressions"]);
    let command = again.lines().find_map(|line| line.trim().strip_prefix("what changed: ")).unwrap();
    assert!(broken.contains(command), "{broken}\n{again}");

    let all = listed(&dir);
    let titles: Vec<&str> = all.iter().map(|(_, title)| title.as_str()).collect();
    assert_eq!(titles.len(), 5, "{titles:?}");
    assert!(titles[0].starts_with("Local evaluation: 1 check failed"), "{titles:?}");
    assert_eq!(titles[1], "Milestone M1 passed");
    assert!(titles[2].starts_with("Local evaluation: all checks passed"));
    assert_eq!(titles[3..], ["Contract approved by tester", "Project created"]);
    let shown = ok(&["history", &all[0].0]);
    assert!(shown.contains("M src/tool.sh  +1 −1") && shown.contains("A decisions/D-1.md"), "{shown}");
    assert!(ok(&["history", &all[2].0, &all[0].0]).contains("src/tool.sh"));

    let lock = fs::read(dir.join("veriport/lock.json")).unwrap();
    let plan = ok(&["rollback", &all[2].0, "--dry-run"]);
    assert!(plan.contains("src/tool.sh") && plan.contains("Nothing was changed"), "{plan}");
    let done = ok(&["rollback", &all[2].0]);
    assert!(done.contains("veriport rollback "), "{done}");
    assert!(fs::read_to_string(dir.join("src/tool.sh")).unwrap().starts_with("tr "));
    assert_eq!(fs::read(dir.join("veriport/lock.json")).unwrap(), lock);
    assert!(dir.join("decisions/D-1.md").exists());
    assert!(ok(&["status"]).contains("rolled back to snapshot"));
    assert_eq!(listed(&dir).len(), 7);
}

#[test]
fn every_command_still_works_without_git() {
    let dir = empty_dir("none");
    let none = Some("/nonexistent/git");
    let (code, _, err) = veriport(&dir, none, &["init", "--request", "rewrite upper"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("no snapshot of the project was made"), "{err}");
    fill(&dir);
    for args in [&WORTH[..], &["approve", "--by", "tester"], &["milestone", "M1", "in_progress"], &["milestone", "M1", "passed"]] {
        let (code, out, err) = veriport(&dir, none, args);
        assert_eq!(code, 0, "{args:?}: {out}{err}");
    }
    #[cfg(unix)]
    {
        let (code, out, err) = veriport(&dir, none, &["eval"]);
        assert_eq!(code, 0, "{out}{err}");
        assert!(!out.contains("Snapshot: ") && err.contains("no snapshot of the project was made"), "{out}{err}");
    }
    assert!(!dir.join(".git").exists());
    // 只有专门看历史的命令才报错，并说怎么装。
    let (code, out, err) = veriport(&dir, none, &["history"]);
    assert!(code != 0 && (out + &err).contains("git is not installed"));
    // 之后装上了 git，下一条命令就开始有历史。
    assert_eq!(veriport(&dir, None, &["relock", "--by", "tester"]).0, 0);
    assert_eq!(listed(&dir).len(), 1);
}

#[test]
fn a_broken_repository_does_not_fail_the_command() {
    let dir = empty_dir("broken");
    write(&dir, ".git/HEAD", "nonsense\n");
    let (code, _, err) = veriport(&dir, None, &["init", "--request", "rewrite upper"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("no snapshot of the project was made"), "{err}");
}

fn interrupted(dir: &Path) {
    let result = veriport(dir, Some("/nonexistent/git"), &["init", "--request", "rewrite upper"]);
    assert_eq!(result.0, 0, "{result:?}");
    fs::create_dir_all(dir.join(".git/refs/heads")).unwrap();
    fs::create_dir_all(dir.join(".git/refs/tags")).unwrap();
    write(dir, ".git/HEAD", "ref: refs/heads/master\n");
    write(dir, ".git/config", "[core]\n\trepositoryformatversion = 0\n\tfilemode = false\n\tbare = false\n\tlogallrefupdates = true\n\tsymlinks = false\n\tignorecase = true\n");
}

#[test]
fn recover_interrupted_init_then_open_a_real_milestone() {
    let root = empty_dir("recover");
    let dir = root.join("工具 with spaces");
    interrupted(&dir);
    fill(&dir);
    write(&dir, ".venv-wsl/pyvenv.cfg", "home = /usr/bin");
    write(&dir, ".venv-wsl/lib/pkg.py", "private dependency");
    write(&dir, ".venv-source/README", "source directory");
    let read = || [".git/HEAD", ".git/config", "src/tool.sh", "veriport/contract.yaml"].map(|rel| fs::read(dir.join(rel)).unwrap());
    let original = read();
    let ok = |args: &[&str]| {
        let (code, out, err) = veriport(&dir, None, args);
        assert_eq!(code, 0, "{args:?}: {out}{err}");
        out
    };
    assert!(veriport(&dir, None, &["history"]).2.contains("recover --git --dry-run"));
    assert!(ok(&["recover", "--git", "--dry-run"]).contains("No changes made"));
    assert!(!dir.join(".git/objects").exists() && !dir.join(".git/info").exists());
    ok(&["recover", "--git", "--apply"]);
    assert_eq!(read(), original);
    assert_eq!(listed(&dir).len(), 1);
    assert_ne!(veriport(&dir, None, &["recover", "--git", "--apply"]).0, 0);
    assert_eq!(listed(&dir).len(), 1);
    let files = ok(&["history", &listed(&dir)[0].0]);
    assert!(files.contains(".venv-source/README") && !files.contains(".venv-wsl/"), "{files}");
    ok(&WORTH);
    ok(&["approve", "--by", "tester"]);
    ok(&["seal"]);
    ok(&["branch", "start", "M1"]);
    let branch = root.join("工具 with spaces-M1");
    assert!(branch.join(".git").is_file());
    assert!(branch.join(".venv-source/README").is_file());
    assert!(!branch.join(".venv-wsl").exists());
    write(&branch, "src/tool.sh", "changed on M1\n");
    assert!(ok(&["branch", "diff", "M1"]).contains("src/tool.sh"));
    assert_eq!(read(), original);
    assert!(!listed(&branch).is_empty());
}

#[test]
fn git_recovery_refuses_existing_metadata() {
    for (n, rel) in [".git/refs/heads/old", ".git/index", ".git/hooks/test", ".git/config", ".git/HEAD", ".git/objects/a"].iter().enumerate() {
        let dir = empty_dir(&format!("refuse-{n}"));
        interrupted(&dir);
        write(&dir, rel, "mine");
        let (code, _, err) = veriport(&dir, None, &["recover", "--git", "--apply"]);
        assert_ne!(code, 0, "{rel}");
        assert!(err.contains("Recovery refused"), "{err}");
        assert_eq!(fs::read(dir.join(rel)).unwrap(), b"mine");
        assert!(!dir.join(".git/info").exists());
    }
}

#[cfg(windows)]
#[test]
fn obsolete_windows_path_shim_uses_its_native_git_and_other_wrappers_are_respected() {
    let root = empty_dir("shim");
    let cmd = root.join("custom.cmd");
    let exe = veriport_core::launch::which("git").unwrap();
    let script = format!("@echo off\r\nsetlocal\r\nset \"GIT_OBJECT_DIRECTORY=%GIT_OBJECT_DIRECTORY:\\\\?\\=%\"\r\n\"{}\" %*\r\nexit /b %errorlevel%\r\n", exe.display());
    fs::write(&cmd, script).unwrap();
    let project = root.join("项目 with spaces");
    let run = |dir: &Path| veriport(dir, cmd.to_str(), &["init", "--request", "test"]);
    let (code, _, err) = run(&project);
    assert_eq!(code, 0, "{err}");
    assert_eq!(listed(&project).len(), 1);

    // This wrapper really does have extra behavior and must never be unwrapped.
    fs::write(&cmd, format!("@echo off\r\necho %* | findstr /C:\"worktree\" >NUL && exit /b 1\r\n\"{}\" %*\r\n", exe.display())).unwrap();
    let refused = root.join("refused");
    let (code, _, err) = run(&refused);
    assert_ne!(code, 0, "{err}");
    assert!(err.contains("milestone worktrees"), "{err}");
    assert!(!refused.join(".git").exists() && !refused.join("veriport/guard.json").exists());
}
