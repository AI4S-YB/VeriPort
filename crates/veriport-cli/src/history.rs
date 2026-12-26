//! `veriport history` 和 `veriport rollback` 的输出。做的事在 veriport_core::history。

use anyhow::Result;
use veriport_core::history::{self, Change, Rollback, Snapshot};
use veriport_core::{t, tf, Project};

fn print_changes(changes: &[Change], indent: &str) {
    for change in changes {
        println!("{indent}{} {}  {}", change.mark(), change.path, change.lines_text());
    }
}

fn print_snapshot(snapshot: &Snapshot) {
    println!("{}  {}  {}", history::short(&snapshot.id), snapshot.when(), snapshot.title());
    println!("          {}", snapshot.changes_text());
}

fn print_left_out(skipped: usize) {
    if skipped > 0 {
        println!("{}", tf!("{skipped} files over {} MB are not in the snapshot", "有 {skipped} 个超过 {} MB 的文件不在快照里", history::LARGE / 1024 / 1024));
    }
}

/// 不带编号：列出快照；一个编号：那一份改了什么；两个：两份之间改了什么。
pub fn show(project: &Project, from: Option<&str>, to: Option<&str>, changes: bool, limit: usize) -> Result<()> {
    match (from, to) {
        (Some(from), Some(to)) => {
            let changes = history::compare(project, from, to)?;
            println!("{}", tf!("From {from} to {to}: {}", "从 {from} 到 {to}：{}", history::changes_text(&changes)));
            print_changes(&changes, "  ");
        }
        (Some(id), None) => {
            let snapshot = history::find(project, id)?;
            print_snapshot(&snapshot);
            print_left_out(snapshot.skipped);
            print_changes(&snapshot.changes, "  ");
        }
        _ => {
            let unsaved = history::unsaved(project)?;
            let Some(unsaved) = unsaved else {
                println!("{}", t!("No snapshots yet; the next veriport eval makes one", "还没有快照；下一次 veriport eval 会存一份"));
                return Ok(());
            };
            println!("{}", tf!("Since the last snapshot: {}", "最新快照之后：{}", history::changes_text(&unsaved)));
            if changes {
                print_changes(&unsaved, "  ");
                return Ok(());
            }
            println!();
            let all = history::list(project, 0)?;
            let shown = if limit == 0 { all.len() } else { limit.min(all.len()) };
            all[..shown].iter().for_each(print_snapshot);
            if shown < all.len() {
                println!("{}", tf!("… {} earlier ones; --limit 0 lists them all", "……更早的还有 {} 份，--limit 0 列出全部", all.len() - shown));
            }
            println!();
            println!("{}", t!("Files of one snapshot: veriport history <id>  Go back to it: veriport rollback <id>", "看一份快照改了哪些文件：veriport history <编号>　退回到它：veriport rollback <编号>"));
        }
    }
    Ok(())
}

fn print_plan(plan: &Rollback) {
    for change in &plan.changes {
        println!("  {} {}  {}", change.mark(), change.path, change.lines_text());
    }
    if !plan.withdrawn.is_empty() {
        println!("{}", tf!("Milestones no longer passed: {}", "收回“通过”的里程碑：{}", plan.withdrawn.join(t!(", ", "、"))));
    }
}

pub fn rollback(project: &Project, actor: &str, id: &str, dry_run: bool) -> Result<()> {
    if dry_run {
        let plan = history::preview(project, id)?;
        println!("{}", tf!("Rolling back to {} would change these implementation files ({}):", "退回到 {} 会动 {} 个实现文件：", plan.target.title(), plan.changes.len()));
        print_plan(&plan);
        println!("{}", t!("Nothing was changed.", "没有做任何改动。"));
        return Ok(());
    }
    let done = history::rollback(project, actor, id)?;
    println!("{}", tf!("Rolled back to {} ({}). Implementation files changed: {}", "已退回到 {}（{}）：实现文件变动 {} 个", history::short(&done.target.id), done.target.title(), done.changes.len()));
    print_plan(&done);
    println!("{}", t!("The acceptance criteria, your decisions, the findings and the event log were left as they are.", "验收标准、你的决定、发现记录和事件日志都没有动。"));
    println!("{}", tf!("To undo it: veriport rollback {}", "要撤销这次退回：veriport rollback {}", history::short(&done.before)));
    println!("{}", t!("No evaluation covers this code now; next: veriport eval", "现在没有针对这份代码的评估；下一步：veriport eval"));
    Ok(())
}
