//! `veriport branch` 的输出。做的事在 veriport_core::branches。

use std::process::ExitCode;

use anyhow::{bail, Result};
use clap::Subcommand;
use veriport_core::branches::{self, Merge, REVIEW_ROUNDS};
use veriport_core::{effort, history, shadow, t, tf, Project};

#[derive(Subcommand)]
pub enum BranchCommand {
    /// Start a milestone in its own git worktree, ../<project>-<milestone>. Refused while a milestone it needs is not merged, or when the user's limit is reached
    Start { milestone: String },
    /// Bring newly sealed checks and the code merged since into a branch. Conflicts are marked in the files
    Update { milestone: String },
    /// List what the branch changed since it started; the reviewer reads this
    Diff { milestone: String },
    /// Record a review (reviewer only): does the branch meet the milestone's requirements. At most two rounds per milestone
    Review {
        milestone: String,
        /// Every requirement is met
        #[arg(long, conflicts_with = "unmet")]
        met: bool,
        /// A requirement that is not met: which one, and what the code does instead (repeatable)
        #[arg(long, value_name = "REQUIREMENT")]
        unmet: Vec<String>,
    },
    /// Merge a branch: the combined code must pass every check of the milestones merged so far, otherwise the project stays as it is. Exits with status 1 when nothing was merged
    Merge {
        milestone: String,
        /// auto | none | sandbox-exec | bwrap
        #[arg(long, default_value = "auto")]
        sandbox: String,
    },
    /// Give up a branch and free its place. Its content stays in git
    Drop { milestone: String },
}

fn show(project: &Project) -> Result<()> {
    let limit = branches::limit();
    let plan = branches::plan(project, limit)?;
    let reviewed = shadow::origin(&project.root).is_none();
    let efforts = effort::all(project);
    println!("{}", tf!("Milestones at the same time: at most {limit}; {} more can start now", "同时做的里程碑：最多 {limit} 个，现在还能开始 {} 个", plan.free.min(plan.ready.len())));
    println!();
    if !plan.open.is_empty() {
        println!("{}", t!("On a branch", "正在做"));
    }
    for (milestone, branch) in &plan.open {
        println!("  {:<6} {}", milestone.id, milestone.title);
        println!("         {}", branch.dir);
        println!("{}", tf!("         next: {}", "         下一步：{}", branch.next_step(&milestone.id, reviewed)));
        if let Some(effort) = efforts.get(&milestone.id).filter(|effort| effort.idle > 0) {
            println!("{}", tf!("         calls without progress in a row: {} (blocked at {})", "         连续没有进展的调用：{} 次（到 {} 次标成受阻）", effort.idle, effort::PATIENCE[2]));
        }
    }
    let row = |milestone: &veriport_core::project::Milestone, note: &str| println!("  {:<6} {}{note}", milestone.id, milestone.title);
    if !plan.ready.is_empty() {
        println!("{}", t!("Can start", "可以开始"));
    }
    for milestone in &plan.ready {
        row(milestone, "");
    }
    if !plan.merged.is_empty() {
        println!("{}", t!("Merged, not passed yet", "已合并，还没有通过"));
        for milestone in &plan.merged {
            row(milestone, "");
        }
    }
    if !plan.waiting.is_empty() {
        println!("{}", t!("Waiting", "等待"));
        for waiting in &plan.waiting {
            row(&waiting.milestone, &tf!("  (needs {})", "（等 {}）", waiting.on.join(t!(", ", "、"))));
        }
    }
    if reviewed && !plan.review.is_empty() {
        for id in &plan.review {
            println!("{}", tf!("Review {id} first (veriport validate --milestone {id}). Preparation of dependent milestones is paused until sealing.", "先核验 {id}（veriport validate --milestone {id}）。封存前暂停准备依赖它的后续里程碑。"));
            crate::suggest_controls(project, id);
        }
    }
    if !plan.prepare.is_empty() && reviewed {
        println!();
        println!("{}", tf!("No sealed acceptance cases yet, the validator can prepare them now: {}", "还没有封存验收用例、验证 Agent 现在就可以准备的：{}", plan.prepare.join(t!(", ", "、"))));
    }
    Ok(())
}

pub fn run(project: &Project, command: Option<BranchCommand>) -> Result<ExitCode> {
    match command {
        None => show(project)?,
        Some(BranchCommand::Start { milestone }) => {
            let dir = branches::start(project, &milestone, branches::limit())?;
            println!("{}", tf!("Milestone {milestone} has its own branch in {}", "里程碑 {milestone} 的分支在 {}", dir.display()));
            println!("{}", t!("Next: call the implementer with this directory as its working directory", "下一步：调用实现 Agent，工作目录给这个目录"));
        }
        Some(BranchCommand::Update { milestone }) => {
            let update = branches::update(project, &milestone)?;
            println!("{}", tf!("{milestone}: {} specs and checks and {} code files brought in", "{milestone}：带入规格和检查 {} 个文件，代码 {} 个文件", update.evidence, update.files));
            if !update.conflicts.is_empty() {
                print_conflicts(&update.conflicts);
                return Ok(ExitCode::from(1));
            }
        }
        Some(BranchCommand::Diff { milestone }) => {
            let changes = branches::changes(project, &milestone)?;
            println!("{}", history::changes_text(&changes));
            for change in &changes {
                println!("  {} {}  {}", change.mark(), change.path, change.lines_text());
            }
        }
        Some(BranchCommand::Review { milestone, met, unmet }) => {
            if met == !unmet.is_empty() {
                bail!("{}", t!("give either --met, or one --unmet for each requirement that is not met", "要么写 --met，要么为每一项没有满足的需求写一个 --unmet"));
            }
            if unmet.iter().any(|item| item.trim().is_empty()) {
                bail!("{}", t!("--unmet needs the requirement and what the code does instead", "--unmet 要写明是哪一项需求、代码实际怎么做的"));
            }
            let verdict = branches::review(project, &milestone, &unmet)?;
            println!("{}", tf!("Recorded: round {} of {REVIEW_ROUNDS} for {milestone}", "已记录：{milestone} 的第 {} / {REVIEW_ROUNDS} 轮审查", verdict.round));
            if verdict.met {
                println!("{}", tf!("Next: veriport branch merge {milestone}", "下一步：veriport branch merge {milestone}"));
            } else if verdict.findings.is_empty() {
                println!("{}", t!("Next: the implementer fixes these points, then the last review round", "下一步：实现 Agent 修好这几项，然后做最后一轮审查"));
            } else {
                println!("{}", tf!("That was the last round. What is still unmet is on record as {}; the implementer fixes it, and the acceptance checks decide at the merge", "这是最后一轮。仍不满足的已记成发现 {}；实现 Agent 修好后合并，由验收检查决定", verdict.findings.join(t!(", ", "、"))));
            }
        }
        Some(BranchCommand::Merge { milestone, sandbox }) => match branches::merge(project, &milestone, &sandbox)? {
            Merge::Conflicts(files) => {
                print_conflicts(&files);
                return Ok(ExitCode::from(1));
            }
            Merge::Failed { attestation, findings, attempts } => {
                crate::print_judged(project, &attestation.body()?.outcome)?;
                println!();
                println!("{}", tf!("{milestone} was not merged and the project is unchanged (attempt {attempts}). The branch now contains the project's latest code: fix it there and merge again", "{milestone} 没有合并，项目没有改动（第 {attempts} 次）。分支里已经是并入主项目最新代码之后的样子：在那里修好再合并"));
                if !findings.is_empty() {
                    println!("{}", tf!("New findings (untriaged): {}", "新建发现记录（未分类）：{}", findings.join(t!(", ", "、"))));
                }
                return Ok(ExitCode::from(1));
            }
            Merge::Done { attestation, changes, snapshot } => {
                crate::print_judged(project, &attestation.body()?.outcome)?;
                println!();
                println!("{}", tf!("{milestone} merged: {}", "{milestone} 已合并：{}", history::changes_text(&changes)));
                if let Some(id) = snapshot {
                    println!("{}", tf!("Snapshot: {}", "快照：{}", history::short(&id)));
                }
                let plan = branches::plan(project, branches::limit())?;
                let ready: Vec<&str> = plan.ready.iter().take(plan.free).map(|milestone| milestone.id.as_str()).collect();
                if !ready.is_empty() {
                    println!("{}", tf!("Can start now: {}", "现在可以开始：{}", ready.join(t!(", ", "、"))));
                }
            }
        },
        Some(BranchCommand::Drop { milestone }) => {
            let last = branches::drop_branch(project, &milestone)?;
            println!("{}", tf!("Dropped the branch of {milestone}. Its last state is snapshot {}", "已放弃 {milestone} 的分支。最后的样子在快照 {}", history::short(&last)));
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn print_conflicts(files: &[String]) {
    println!("{}", t!("Both the branch and the project changed these files; the conflicts are marked in the branch:", "分支和主项目都改了这些文件，冲突已标在分支里："));
    for file in files {
        println!("  {file}");
    }
    println!("{}", t!("Next: the implementer keeps the behavior of both sides, removes the markers and makes veriport eval pass", "下一步：由实现 Agent 保留两边的行为、去掉标记，并让 veriport eval 通过"));
}
