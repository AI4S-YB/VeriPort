//! “文档”页背后：列得出、改得了该改的，锁定的和别人的记录改不了。

use std::fs;

use veriport_core::documents::{self, Access, Saved};
use veriport_core::project::Project;
use veriport_core::{events, history, lock, template};

const CONTRACT: &str = "veriport/contract.yaml";
const MILESTONES: &str = "veriport/milestones.yaml";
const SPEC: &str = "specs/01-reading.md";

fn project(name: &str) -> Project {
    let dir = std::env::temp_dir().join(format!("veriport-documents-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    template::init(&dir, "rewrite tool in Rust").unwrap();
    Project::discover(&dir).unwrap()
}

fn drafted(name: &str) -> Project {
    let project = project(name);
    let text = fs::read_to_string(project.path(CONTRACT)).unwrap().replacen("  name: \"\"", "  name: \"tool\"", 1);
    fs::write(project.path(CONTRACT), text).unwrap();
    fs::write(project.path(MILESTONES), "milestones:\n  - id: M1\n    title: read input\n").unwrap();
    fs::write(project.path(SPEC), "# Reading `input`\n\nOne record per line.\n").unwrap();
    project
}

fn listed(project: &Project) -> Vec<String> {
    documents::list(project).into_iter().map(|doc| doc.rel).collect()
}

#[test]
fn only_what_has_been_written_is_listed() {
    assert!(listed(&project("empty")).is_empty(), "模板里的空壳不算文档");
    let project = drafted("list");
    fs::write(project.path("decisions/0001-order.md"), "why\n").unwrap();
    fs::write(project.path("veriport/profile.md"), "# Profile\n\nslow\n").unwrap();
    assert_eq!(listed(&project), [CONTRACT, MILESTONES, SPEC, "veriport/profile.md", "decisions/0001-order.md"]);
    let docs = documents::list(&project);
    assert_eq!((docs[2].title.as_str(), docs[4].title.as_str()), ("Reading input", "0001-order"));
    assert!(docs[..3].iter().all(|doc| doc.access == Access::Edit) && docs[3..].iter().all(|doc| doc.access == Access::Read));

    // 契约写坏了也要列出来，看得到才改得好。
    fs::write(project.path(CONTRACT), "reference: [\n").unwrap();
    assert!(documents::read(&project, CONTRACT).unwrap().blocks().is_none());
}

#[test]
fn nothing_outside_the_list_can_be_read_or_changed() {
    let project = drafted("outside");
    for rel in ["../secret.md", "/etc/hosts", "specs/../veriport/guard.json", "veriport/guard.json", "veriport/evaluator.yaml", "specs/none.md"] {
        assert!(documents::read(&project, rel).is_err(), "{rel}");
        assert!(documents::save(&project, rel, "", "x").is_err(), "{rel}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/hosts", project.path("specs/link.md")).unwrap();
        assert!(documents::read(&project, "specs/link.md").is_err(), "不跟着符号链接走");
    }
}

#[test]
fn a_change_is_checked_saved_and_recorded() {
    let project = drafted("save");
    let page = documents::read(&project, SPEC).unwrap();
    assert_eq!(documents::save(&project, SPEC, &page.version, page.text.trim_end()).unwrap(), Saved::Same);
    assert_eq!(documents::save(&project, SPEC, &page.version, "# Reading\n\nTwo records per line.").unwrap(), Saved::Done);
    assert_eq!(fs::read_to_string(project.path(SPEC)).unwrap(), "# Reading\n\nTwo records per line.\n");
    // 用旧的那一版再存：文件已经变了，不盖掉。
    assert_eq!(documents::save(&project, SPEC, &page.version, "mine\n").unwrap(), Saved::Conflict);
    assert!(fs::read_to_string(project.path(SPEC)).unwrap().contains("Two records"));

    let log = events::load(&project);
    assert_eq!(log.iter().filter(|event| event.kind == "edit").count(), 1);
    assert_eq!(veriport_core::cast::of_event(log.last().unwrap()).key, "researcher");
    if history::find_git().is_some() {
        let kinds: Vec<_> = history::list(&project, 10).unwrap().into_iter().map(|one| one.kind).collect();
        assert_eq!(kinds, [history::Kind::Edit, history::Kind::BeforeEdit], "改之前的内容也留着");
    }

    let page = documents::read(&project, MILESTONES).unwrap();
    for broken in ["milestones: [", "milestones:\n  - {id: M1, title: a, needs: [M9]}\n", " \n"] {
        assert!(documents::save(&project, MILESTONES, &page.version, broken).is_err(), "{broken}");
    }
    assert_eq!(fs::read_to_string(project.path(MILESTONES)).unwrap(), page.text);
}

#[test]
fn an_approved_contract_can_only_be_read() {
    let project = drafted("locked");
    let contract = documents::read(&project, CONTRACT).unwrap();
    lock::approve(&project, "Xu").unwrap();
    let error = documents::save(&project, CONTRACT, &contract.version, &contract.text.replace("tool", "other")).unwrap_err();
    assert!(error.to_string().contains("relock"), "{error:#}");
    assert!(lock::check(&project).unwrap().intact());
    assert_eq!(documents::read(&project, CONTRACT).unwrap().doc.access, Access::Locked { by: "Xu".into(), at: lock::load(&project).unwrap().contract.unwrap().approved_at });

    // 规格不在锁定范围里，批准之后也能改。
    let spec = documents::read(&project, SPEC).unwrap();
    assert_eq!(documents::save(&project, SPEC, &spec.version, "# Reading\n").unwrap(), Saved::Done);
    assert!(lock::check(&project).unwrap().intact());
}

#[test]
fn line_endings_stay_as_they_were() {
    let project = drafted("crlf");
    fs::write(project.path(SPEC), "# a\r\n\r\nb\r\n").unwrap();
    let page = documents::read(&project, SPEC).unwrap();
    assert_eq!(documents::save(&project, SPEC, &page.version, "# a\n\nb\n").unwrap(), Saved::Same);
    assert_eq!(documents::save(&project, SPEC, &page.version, "# a\n\nc\n").unwrap(), Saved::Done);
    assert_eq!(fs::read(project.path(SPEC)).unwrap(), b"# a\r\n\r\nc\r\n");
}
