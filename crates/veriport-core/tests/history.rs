//! 快照和退回：存了什么、列出什么、退回动什么不动什么。

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use veriport_core::events::{self, EvalBrief};
use veriport_core::guard::{evaluate_hook, Decision, HookInput};
use veriport_core::history::{self, Edit, Kind, Tally};
use veriport_core::attest::{self, Trust};
use veriport_core::{findings, lock, regress, report, template, Project};

const GOOD: &str = "tr a-z A-Z < \"$1/in.txt\" > \"$2/out.txt\"\n";
const BAD: &str = "cat \"$1/in.txt\" > \"$2/out.txt\"\n";

fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veriport-history-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::canonicalize(dir).unwrap()
}

fn write(project: &Project, rel: &str, text: &str) {
    let path = project.path(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(project: &Project, rel: &str) -> String {
    fs::read_to_string(project.path(rel)).unwrap()
}

/// 参考软件是“把每行转成大写”，实现是 `src/tool.sh`。契约已批准，验收清单已封存。
fn project_in(root: PathBuf) -> Project {
    template::init(&root, "rewrite upper").unwrap();
    let project = Project::discover(&root).unwrap();
    let contract = read(&project, "veriport/contract.yaml");
    write(&project, "veriport/contract.yaml", &contract.replacen("  name: \"\"", "  name: upper", 1));
    write(&project, "veriport/milestones.yaml", "milestones:\n  - id: M1\n    title: upper\n    oracle: output\n    acceptance: m1\n");
    write(&project, "tests/fixtures/c1/in.txt", "alpha\nbeta\n");
    write(&project, "tests/oracle/c1/out.txt", "ALPHA\nBETA\n");
    write(&project, "tests/acceptance/candidate.yaml", "sources: [\"src/**\"]\nbuild: \"\"\nunit: \"\"\nbin: src/tool.sh\n");
    write(&project, "tests/acceptance/cases/m1.yaml", "cases:\n  - id: c1\n    milestone: M1\n    input: tests/fixtures/c1\n    run: \"sh {bin} {input} {out}\"\n    outputs:\n      - { path: out.txt, oracle: tests/oracle/c1/out.txt }\n");
    write(&project, "holdout/h1/in.txt", "secret\n");
    write(&project, "src/tool.sh", GOOD);
    lock::approve(&project, "auto").unwrap();
    lock::seal(&project).unwrap();
    events::record(&project, "init", "Project created", "");
    project
}

fn project(name: &str) -> Project {
    project_in(empty_dir(name))
}

/// 做一次本地评估并存一份快照，和 `veriport eval` 一样。
fn evaluate(project: &Project) -> String {
    let local = attest::evaluate_local(project, "auto", false).unwrap();
    attest::save(project, &local).unwrap();
    let brief = EvalBrief::from_attestation(&local, Trust::Local).unwrap();
    history::snapshot(project, Kind::Eval, "", Some(Tally::from(&brief))).unwrap()
}

fn paths(changes: &[history::Change]) -> Vec<&str> {
    changes.iter().map(|change| change.path.as_str()).collect()
}

fn git(project: &Project, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(&project.root).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// 项目自己的说明之外，每个目录下的文件和内容。
fn contents(project: &Project, dirs: &[&str]) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut open: Vec<PathBuf> = dirs.iter().map(|dir| project.path(dir)).collect();
    while let Some(path) = open.pop() {
        if path.is_dir() {
            open.extend(fs::read_dir(&path).unwrap().map(|entry| entry.unwrap().path()));
        } else if path.is_file() {
            found.push((path.to_string_lossy().into_owned(), fs::read(&path).unwrap()));
        }
    }
    found.sort();
    found
}

#[test]
fn snapshots_say_why_what_and_how_it_went() {
    let p = project("list");
    assert!(history::unsaved(&p).unwrap().is_none());
    assert!(history::list(&p, 0).unwrap().is_empty());
    let first = evaluate(&p);
    assert_eq!(history::latest(&p).as_deref(), Some(first.as_str()));

    write(&p, "src/tool.sh", BAD);
    write(&p, "src/带 空格.sh", "one\ntwo\n");
    let unsaved = history::unsaved(&p).unwrap().unwrap();
    assert_eq!(paths(&unsaved), ["src/tool.sh", "src/带 空格.sh"]);
    let second = evaluate(&p);
    write(&p, "decisions/D-1.md", "why\n");
    fs::remove_file(p.path("src/带 空格.sh")).unwrap();
    let third = history::snapshot(&p, Kind::Milestone, "M1", None).unwrap();

    let all = history::list(&p, 0).unwrap();
    assert_eq!(all.iter().map(|one| one.id.as_str()).collect::<Vec<_>>(), [&third, &second, &first]);
    assert_eq!(all.iter().map(|one| one.kind).collect::<Vec<_>>(), [Kind::Milestone, Kind::Eval, Kind::Eval]);
    assert!(all[2].result.unwrap().ok() && all[2].title().contains("passed"), "{}", all[2].title());
    assert!(!all[1].result.unwrap().ok() && all[1].title().contains("failed"), "{}", all[1].title());
    assert_eq!(all[0].title(), "Milestone M1 passed");
    let tool = all[1].changes.iter().find(|change| change.path == "src/tool.sh").unwrap();
    assert_eq!((tool.edit, tool.lines, tool.implementation), (Edit::Modified, Some((1, 1)), true));
    assert_eq!(all[1].changes.iter().find(|change| change.path.contains("空格")).unwrap().lines, Some((2, 0)));
    assert_eq!(all[0].changes.iter().map(|change| (change.path.as_str(), change.edit, change.implementation)).collect::<Vec<_>>(), [("src/带 空格.sh", Edit::Deleted, true), ("decisions/D-1.md", Edit::Added, false)]);
    assert_eq!(history::list(&p, 1).unwrap().len(), 1);

    assert_eq!(history::find(&p, history::short(&second)).unwrap().id, second);
    assert!(paths(&history::compare(&p, &first, &third).unwrap()).contains(&"src/tool.sh"));
    assert!(!paths(&history::compare(&p, &first, &third).unwrap()).contains(&"src/带 空格.sh"));
    for wrong in ["HEAD", "00000000", "ab", "--all"] {
        assert!(history::find(&p, wrong).is_err(), "{wrong}");
    }
    // 署名是工具的，换台机器也一样。
    assert_eq!(git(&p, &["log", "-1", "--format=%an <%ae>"]), "VeriPort <snapshots@veriport.invalid>");
}

#[test]
fn private_bulky_and_temporary_files_stay_out() {
    let p = project("scope");
    write(&p, "target/debug/x", "x");
    write(&p, "tools/target/x", "x");
    write(&p, ".veriport-runs/r/env", "KEY=1");
    write(&p, "references/upstream/a.c", "x");
    write(&p, "veriport/.actor", "x");
    write(&p, "notes/evaluator.key", "x");
    write(&p, "evaluator/holdout/h1/in.txt", "secret\n");
    write(&p, "veriport/evaluator.yaml", &format!("public_keys: []\nremote: {}\n", serde_json::to_string(&p.path("evaluator")).unwrap()));
    fs::File::create(p.path("tests/fixtures/big.bin")).unwrap().set_len(history::LARGE + 1).unwrap();
    // 实现文件即使被忽略了也要存：代码指纹算了它。
    write(&p, "src/gen.tmp", "x");
    let id = history::snapshot(&p, Kind::Eval, "", None).unwrap();
    let files = git(&p, &["ls-tree", "-r", "--name-only", &id]);
    let has = |path: &str| files.lines().any(|line| line == path);
    assert!(has("src/tool.sh") && has("src/gen.tmp") && has("veriport/lock.json") && has("veriport/events.jsonl") && has("tests/oracle/c1/out.txt"), "{files}");
    for secret in ["holdout/h1/", "target/", ".veriport-runs", "references/upstream", ".actor", "evaluator.key", "evaluator/", "big.bin"] {
        assert!(!files.lines().any(|line| line.contains(secret)), "{secret}: {files}");
    }
    assert_eq!(history::find(&p, &id).unwrap().skipped, 1);
    // 自己提交一次也带不进去；这样的提交照样列出来。
    write(&p, "decisions/D-1.md", "why\n");
    git(&p, &["add", "-A"]);
    git(&p, &["-c", "user.name=A", "-c", "user.email=a@example.com", "commit", "-q", "-m", "by hand"]);
    let files = git(&p, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(files.contains("decisions/D-1.md") && !files.contains("holdout/") && !files.contains("evaluator.key"), "{files}");
    let last = history::list(&p, 1).unwrap().remove(0);
    assert_eq!((last.kind, last.title().as_str()), (Kind::Other, "by hand"));
}

#[test]
fn an_existing_repository_is_used_without_touching_the_users_work() {
    let root = empty_dir("existing");
    let run = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&root).args(["-c", "user.name=A", "-c", "user.email=a@example.com"]).args(args).output().unwrap().status.success(), "{args:?}");
    run(&["init", "-q", "-b", "main"]);
    fs::write(root.join("README"), "mine\n").unwrap();
    run(&["add", "README"]);
    run(&["commit", "-q", "-m", "mine"]);
    let p = project_in(root);
    git(&p, &["add", "src/tool.sh"]);
    // 钩子不运行，否则用户仓库里的检查会挡住快照。
    write(&p, ".git/hooks/reference-transaction", "#!/bin/sh\nexit 1\n");
    let before = (git(&p, &["rev-parse", "HEAD"]), git(&p, &["symbolic-ref", "HEAD"]), git(&p, &["status", "--porcelain"]));
    evaluate(&p);
    write(&p, "src/tool.sh", BAD);
    let bad = evaluate(&p);
    write(&p, "src/tool.sh", GOOD);
    let after = (git(&p, &["rev-parse", "HEAD"]), git(&p, &["symbolic-ref", "HEAD"]), git(&p, &["status", "--porcelain"]));
    assert_eq!((&before.0, &before.1), (&after.0, &after.1));
    assert!(before.2.contains("A  src/tool.sh") && after.2.contains("A  src/tool.sh"), "{} / {}", before.2, after.2);
    history::rollback(&p, "terminal", &bad).unwrap();
    assert_eq!(git(&p, &["rev-parse", "main"]), before.0);
    assert_eq!(history::list(&p, 0).unwrap().len(), 4);
}

#[test]
fn a_project_inside_another_repository_keeps_its_own_history() {
    let outer = empty_dir("outer");
    assert!(Command::new("git").arg("-C").arg(&outer).args(["init", "-q"]).status().unwrap().success());
    fs::create_dir_all(outer.join("port")).unwrap();
    let p = project_in(outer.join("port"));
    assert_eq!(history::surrounding(&p.root), Some(outer.clone()));
    evaluate(&p);
    assert!(p.path(".git").is_dir());
    let refs = Command::new("git").arg("-C").arg(&outer).args(["for-each-ref"]).output().unwrap();
    assert!(refs.status.success() && refs.stdout.is_empty());
}

#[test]
fn a_rollback_restores_the_implementation_and_nothing_else() {
    let p = project("rollback");
    write(&p, "src/old/part.sh", "old\n");
    let good = evaluate(&p);
    p.set_milestone("M1", "passed").unwrap();
    history::snapshot(&p, Kind::Milestone, "M1", None).unwrap();

    write(&p, "src/tool.sh", BAD);
    write(&p, "src/new/extra.sh", "new\n");
    fs::remove_dir_all(p.path("src/old")).unwrap();
    write(&p, "decisions/D-1.md", "why\n");
    write(&p, "validation/findings/F-9.md", "found\n");
    write(&p, "tests/acceptance/cases/m2.yaml", "cases: []\n");
    lock::seal(&p).unwrap();
    let bad = evaluate(&p);

    // 预览不改任何东西。
    let plan = history::preview(&p, &good).unwrap();
    assert_eq!(paths(&plan.changes), ["src/new/extra.sh", "src/old/part.sh", "src/tool.sh"]);
    assert_eq!(read(&p, "src/tool.sh"), BAD);

    let keep = ["veriport/lock.json", "veriport/contract.yaml", "veriport/milestones.yaml", "decisions", "validation", "tests", "holdout"];
    let (kept, log) = (contents(&p, &keep), read(&p, "veriport/events.jsonl"));
    let done = history::rollback(&p, "terminal", &good).unwrap();
    assert_eq!(read(&p, "src/tool.sh"), GOOD);
    assert_eq!(read(&p, "src/old/part.sh"), "old\n");
    assert!(!p.path("src/new").exists());
    assert_eq!(contents(&p, &keep), kept);
    let now = read(&p, "veriport/events.jsonl");
    assert!(now.starts_with(&log) && now[log.len()..].lines().count() == 1, "{now}");
    assert_eq!(events::load(&p).last().unwrap().kind, "rollback");
    assert!(read(&p, "veriport/ledger.md").contains("rollback by the researcher"));

    // 历史只增不减，退回前后各有一份。
    let all = history::list(&p, 0).unwrap();
    assert_eq!(all.iter().map(|one| one.kind).collect::<Vec<_>>(), [Kind::Rollback, Kind::BeforeRollback, Kind::Eval, Kind::Milestone, Kind::Eval]);
    assert_eq!(done.before, all[1].id);
    assert_eq!(all[2].id, bad);

    // 这份代码以前评估过，但退回之后要重新评估才算数。
    let stale = |p: &Project| report::summarize(p).unwrap().blockers.iter().any(|text| text.contains("changed since the last evaluation"));
    assert!(stale(&p), "{:?}", report::summarize(&p).unwrap().blockers);
    // 评估时间精确到秒：和退回之前的那次评估错开一秒，才分得出是新的一次。
    std::thread::sleep(std::time::Duration::from_millis(1100));
    evaluate(&p);
    assert!(!stale(&p));

    // 撤销退回：回到退回之前的样子。
    history::rollback(&p, "terminal", &done.before).unwrap();
    assert_eq!(read(&p, "src/tool.sh"), BAD);
    assert!(p.path("src/new/extra.sh").exists() && !p.path("src/old").exists());
    assert!(history::rollback(&p, "terminal", &bad).unwrap_err().to_string().contains("already the same"));
}

#[test]
fn a_milestone_loses_its_pass_but_never_gains_one() {
    let p = project("milestone");
    let early = evaluate(&p);
    write(&p, "src/tool.sh", BAD);
    p.set_milestone("M1", "passed").unwrap();
    let passed = evaluate(&p);
    assert_eq!(history::preview(&p, &early).unwrap().withdrawn, ["M1"]);
    history::rollback(&p, "terminal", &early).unwrap();
    assert_ne!(p.state().unwrap().milestones["M1"], "passed");
    history::rollback(&p, "terminal", &passed).unwrap();
    assert_ne!(p.state().unwrap().milestones["M1"], "passed");
}

#[test]
fn agents_can_look_at_the_history_but_not_change_it() {
    let p = project("guard");
    history::snapshot(&p, Kind::Init, "", None).unwrap();
    let said = |role: Option<&str>, tool: &str, input: serde_json::Value| {
        evaluate_hook(&HookInput { cwd: p.root.to_string_lossy().into_owned(), tool_name: tool.into(), tool_input: input, agent_type: role.map(str::to_string), agent_id: None, hook_event_name: None })
    };
    for role in [None, Some("veriport:implementer"), Some("veriport:validator"), Some("veriport:triager"), Some("general-purpose")] {
        for command in ["veriport rollback 1a2b3c4d", "cd . && veriport rollback 1a2b3c4d --dry-run", "rm -rf .git", "git reset --hard HEAD~1", "git commit --amend -m x", "git rebase -i HEAD~3", "git branch -D veriport-snapshots", "git push --force", "git checkout -f HEAD~2"] {
            assert!(matches!(said(role, "Bash", serde_json::json!({"command": command})), Decision::Deny(_)), "{role:?}: {command}");
        }
        for command in ["veriport history", "veriport history 1a2b3c4d", "git log --oneline", "git diff", "git status"] {
            assert_eq!(said(role, "Bash", serde_json::json!({"command": command})), Decision::Allow, "{role:?}: {command}");
        }
        assert!(matches!(said(role, "Write", serde_json::json!({"file_path": ".git/config"})), Decision::Deny(_)), "{role:?}");
    }
}

/// 每次评估之间错开一秒：证明文件的名字精确到秒。
fn evaluate_next(project: &Project) -> String {
    std::thread::sleep(std::time::Duration::from_millis(1100));
    evaluate(project)
}

#[test]
fn a_check_that_broke_points_at_what_changed_when_it_broke() {
    let p = project("regress");
    evaluate(&p);
    write(&p, "decisions/D-1.md", "why\n");
    let good = evaluate_next(&p);
    assert!(regress::find(&p).unwrap().is_empty());

    write(&p, "src/tool.sh", BAD);
    // 存快照之前就能查：和工作区比。
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let local = attest::evaluate_local(&p, "auto", false).unwrap();
    attest::save(&p, &local).unwrap();
    let sync = findings::sync_from_eval(&p, &local.body().unwrap().outcome).unwrap();
    let now = regress::find(&p).unwrap();
    assert_eq!((now.len(), now[0].good.id.as_str(), now[0].bad.as_deref()), (1, good.as_str(), None));
    assert_eq!(paths(&now[0].changes), ["src/tool.sh"]);
    regress::annotate(&p, &now, &sync.created).unwrap();
    let finding = read(&p, &format!("validation/findings/{}.md", sync.created[0]));
    assert!(finding.contains(history::short(&good)) && finding.contains("`src/tool.sh`"), "{finding}");
    assert_eq!(findings::load_all(&p).unwrap()[0].problems, Vec::<String>::new());
    let bad = history::snapshot(&p, Kind::Eval, "", None).unwrap();

    // 之后又改了别的，还是没过：指向的仍是弄坏它的那一次。
    write(&p, "src/other.sh", "x\n");
    evaluate_next(&p);
    let later = regress::find(&p).unwrap();
    assert_eq!((later.len(), later[0].bad.as_deref()), (1, Some(bad.as_str())));
    assert_eq!(paths(&later[0].changes), ["src/tool.sh"]);
    let command = later[0].diff_command().unwrap();
    assert_eq!(command, format!("git diff {} {} -- src", history::short(&good), history::short(&bad)));
    assert!(git(&p, &command.split(' ').skip(1).collect::<Vec<_>>()).contains("+cat "));

    // 研究者接受了这处差异，就不再当作弄坏了。
    veriport_core::rulings::decide(&p, &sync.created[0], "acceptable", "Xu", "").unwrap();
    assert!(regress::find(&p).unwrap().is_empty());
    fs::remove_file(p.path(veriport_core::rulings::RULINGS)).unwrap();
    assert_eq!(regress::find(&p).unwrap().len(), 1);

    // 修好了就不再列出。
    write(&p, "src/tool.sh", GOOD);
    evaluate_next(&p);
    assert!(regress::find(&p).unwrap().is_empty());
}

#[test]
fn a_broken_build_and_a_check_that_never_passed_are_told_apart() {
    let p = project("regress-build");
    write(&p, "tests/acceptance/candidate.yaml", "sources: [\"src/**\"]\nbuild: \"sh src/build.sh\"\nunit: \"\"\nbin: src/tool.sh\n");
    write(&p, "src/build.sh", "exit 0\n");
    write(&p, "src/tool.sh", BAD);
    evaluate(&p);
    assert!(regress::find(&p).unwrap().is_empty(), "从来没通过的检查不算");
    write(&p, "src/build.sh", "exit 1\n");
    evaluate_next(&p);
    let found = regress::find(&p).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].checks.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), [veriport_core::eval::BUILD_KEY]);
    assert_eq!(paths(&found[0].changes), ["src/build.sh"]);
    // 构建修好之后，它不再列出。
    write(&p, "src/build.sh", "exit 0\n");
    evaluate_next(&p);
    assert!(regress::find(&p).unwrap().is_empty());
}
