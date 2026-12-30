//! Small, shared desktop/Web interface to the same project operations as the CLI.
//! Network and filesystem work is performed outside the UI state lock.
use crate::{
    environment::{self, Preset, Route},
    evidence,
    hosted::{self, Step},
    inputs::{self, Scope},
    jobs, lock, storage, Project,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Serialize, Debug)]
pub struct View {
    pub revision: String,
    pub route: Route,
    pub summary: String,
    pub server: bool,
    pub local_build: bool,
    pub local_evaluator: bool,
    pub project: bool,
    pub branch: Option<String>,
}

pub fn view(dir: &Path) -> Result<View> {
    let route = environment::route(dir)?;
    let project = dir.join(crate::project::GUARD).is_file();
    let server = std::env::var("VERIPORT_SERVICE").as_deref() == Ok("scheduler");
    let local_build = route.execution.is_none() && route.scheduler.is_none();
    let local_evaluator = local_build && route.evaluator.is_none();
    let branch = if route.scheduler.is_some() {
        hosted::workcopy(dir)
            .ok()
            .flatten()
            .and_then(|w| w.milestone)
    } else {
        crate::branches::mark(dir).map(|m| m.milestone)
    };
    let revision = lock::hash_bytes(&serde_json::to_vec(&(
        dir.canonicalize()?,
        &route,
        server,
        project,
        &branch,
    ))?);
    let summary = route.summary();
    Ok(View {
        revision,
        route,
        summary,
        server,
        local_build,
        local_evaluator,
        project,
        branch,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Action {
    Configure {
        preset: Box<Preset>,
    },
    Check,
    Preview {
        scope: Scope,
    },
    ValidatePreview {
        milestone: String,
    },
    BranchFiles {
        milestone: String,
        review: Option<String>,
    },
    Authorize {
        scope: Scope,
        review: String,
    },
    Audit,
    Recovery,
    Checkout {
        milestone: Option<String>,
    },
    Push,
    Run {
        unit: bool,
        id: String,
        milestone: Option<String>,
        question: Option<String>,
    },
    Jobs,
    Status {
        id: String,
        cancel: bool,
    },
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Reply {
    pub text: String,
    pub review: Option<(Scope, String, Option<String>)>,
    pub jobs: Vec<Row>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub id: String,
    pub label: String,
    pub active: bool,
}

fn worker_phase(phase: jobs::Phase) -> &'static str {
    match phase {
        jobs::Phase::Sending => t!("Sending", "正在发送"),
        jobs::Phase::Queued => t!("Queued", "排队中"),
        jobs::Phase::Running => t!("Running", "运行中"),
        jobs::Phase::Failed => t!("Failed", "执行失败"),
        jobs::Phase::Cancelled => t!("Cancelled", "已取消"),
        jobs::Phase::Completed => t!("Completed", "已完成"),
        jobs::Phase::Unknown => t!("Unknown", "状态待确认"),
        jobs::Phase::Stale => t!("Stale", "输入已变化"),
    }
}

impl Reply {
    fn message(text: String) -> Self {
        Self {
            text,
            ..Default::default()
        }
    }
    fn development(s: &jobs::Status) -> Row {
        let active = matches!(
            s.phase,
            jobs::Phase::Sending
                | jobs::Phase::Queued
                | jobs::Phase::Running
                | jobs::Phase::Unknown
        );
        let outcome = if s.result.get("success").and_then(|v| v.as_bool()) == Some(false) {
            t!("command failed", "命令未通过")
        } else {
            ""
        };
        Row {
            id: s.id.clone(),
            label: format!(
                "{} · {} · {} {} · {} · {}",
                s.target,
                s.operation,
                worker_phase(s.phase),
                outcome,
                s.request.chars().take(12).collect::<String>(),
                s.detail
            ),
            active,
        }
    }
    fn status(s: jobs::Status) -> Self {
        let mut reply = Self::message(s.detail.clone());
        if s.target != "local" {
            reply.jobs.push(Self::development(&s));
        }
        if let Ok(r) = serde_json::from_value::<jobs::BuildResult>(s.result.clone()) {
            let outcome = if r.success {
                t!("Passed", "通过")
            } else {
                t!("Failed", "失败")
            };
            reply.text = format!(
                "{outcome} · {} · {} · {} · {}\n{}\n{}\n{}",
                s.operation,
                r.platform,
                r.compiler,
                worker_phase(s.phase),
                s.detail,
                r.stdout,
                r.stderr
            );
        } else if !s.result.is_null() {
            reply.text.push_str(&format!("\n{}", s.result));
        }
        reply
    }
    fn hosted(j: hosted::Job) -> Self {
        Self {
            text: j.logs.join("\n"),
            jobs: vec![server_row(&j)],
            review: None,
        }
    }
}

pub fn server_row(j: &hosted::Job) -> Row {
    let phase = match j.phase {
        hosted::Phase::Queued => t!("Queued", "排队中"),
        hosted::Phase::Waiting => t!("Waiting", "等待决定"),
        hosted::Phase::Running => t!("Running", "运行中"),
        hosted::Phase::Failed => t!("Failed", "执行失败"),
        hosted::Phase::Cancelled => t!("Cancelled", "已取消"),
        hosted::Phase::Completed => t!("Completed", "已完成"),
        hosted::Phase::Unknown => t!("Unknown", "状态待确认"),
        hosted::Phase::Stale => t!("Stale", "输入已变化"),
    };
    let mut label = format!(
        "{} · {} · {}/{} · {} · {}",
        j.milestone.as_deref().unwrap_or(t!("main", "主分支")),
        phase,
        j.completed,
        j.steps.len(),
        j.steps
            .iter()
            .map(|s| s.name())
            .collect::<Vec<_>>()
            .join(" → "),
        j.base.chars().take(12).collect::<String>()
    );
    if !j.detail.is_empty() {
        label.push_str(&format!(" · {}", j.detail));
    }
    Row {
        id: j.id.clone(),
        label,
        active: !j.phase.terminal(),
    }
}

pub fn execute(dir: &Path, revision: &str, action: Action) -> Result<Reply> {
    let current = view(dir)?;
    ensure!(
        revision == current.revision,
        "{}",
        t!(
            "The project or environment changed. Refresh before continuing.",
            "项目或环境已变化，请刷新后再操作"
        )
    );
    if current.server {
        ensure!(
            dir.canonicalize()? == hosted::workspace()?,
            "wrong scheduler project"
        );
        ensure!(
            current.route.scheduler.is_none(),
            "configure a local scheduler on this server"
        );
    }
    let client = current.route.scheduler.is_some();
    let project = Project {
        root: dir.canonicalize()?,
    };
    let project_only = || -> Result<()> {
        ensure!(
            current.project && !client,
            "{}",
            t!("Choose a VeriPort project first.", "请先选择 VeriPort 项目")
        );
        storage::verify_owner(&project)
    };
    let review_project = |scope: &Scope| -> Result<()> {
        if client {
            ensure!(
                scope == &Scope::Sources && hosted::workcopy(dir)?.is_some(),
                "check out a working copy first"
            );
        } else {
            project_only()?;
            ensure!(scope != &Scope::Sources, "select a hosted workspace");
        }
        Ok(())
    };
    Ok(match action {
        Action::Configure { preset } => {
            let _lease = hosted::server_lease()?;
            ensure!(
                !current.server || preset.scheduler.is_none(),
                "nested scheduling is disabled"
            );
            ensure!(preset.scheduler.is_none() || (!current.project && preset.execution.is_none() && preset.evaluator.is_none()),
             "use a separate directory for a hosted copy and configure the execution hosts on the server");
            let route = environment::configure(dir, *preset)?;
            Reply::message(route.summary())
        }
        Action::Check => {
            let checks = environment::check(dir)?;
            let text = checks
                .into_iter()
                .map(|c| {
                    let result = if c.problems.is_empty() {
                        t!("Ready", "就绪").to_owned()
                    } else {
                        c.problems.join(" · ")
                    };
                    let mut line = format!("{} · {} · {result}", c.role, c.host);
                    if !c.agent_problems.is_empty() {
                        line.push_str(&tf!(
                            "\nAgent requirements · {}",
                            "\nAgent 运行还需检查 · {}",
                            c.agent_problems.join(" · ")
                        ));
                    }
                    if let Some(d) = c.detected {
                        line.push_str(&format!(
                            "\n{} · {}-{} · VeriPort {} · v{} · {} · {} MiB",
                            d.host,
                            d.os,
                            d.arch,
                            d.version,
                            d.protocol,
                            d.directory.display(),
                            d.free_mb
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "?".into())
                        ));
                        if matches!(c.role.as_str(), "execution" | "evaluation") {
                            line.push_str(&format!(
                                "\n{} · {} · linker={} · sh={} · {} · isolation={} · dedicated={}",
                                d.cargo.as_deref().unwrap_or("—"),
                                d.rustc.as_deref().unwrap_or("—"),
                                d.linker,
                                d.shell,
                                d.sandbox,
                                d.isolation_tested,
                                d.dedicated_runner
                            ));
                        } else {
                            line.push_str(&format!(
                                "\nGit={} · plugin={} · {} · gateway={:?}",
                                d.git,
                                d.plugin,
                                d.agents.join(", "),
                                d.gateway_reachable
                            ));
                        }
                        if let Some(tools) = d.reference_tools {
                            line.push_str(&tf!(
                                "\nOptional reference tools · Python 3={} · uv={}",
                                "\n参考软件可选工具 · Python 3={} · uv={}",
                                tools.python3, tools.uv
                            ));
                        }
                        if c.role == "execution" && current.route.execution.is_some() {
                            line.push_str(&tf!(
                                "\nWorker sandbox policy · {}",
                                "\n构建服务沙箱策略 · {}",
                                d.worker_sandbox.as_deref().unwrap_or("unknown")
                            ));
                        }
                        if let Some(key) = d.evaluator_key {
                            line.push_str(&format!("\n{key}"));
                        }
                    }
                    line
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            Reply::message(text)
        }
        Action::ValidatePreview { milestone } => {
            project_only()?;
            use crate::eval::validation;
            let declarations = validation::declarations(&project, Some(&milestone))?;
            let scope = Scope::Validate(validation::files(&project, &declarations)?);
            execute(dir, revision, Action::Preview { scope })?
        }
        Action::BranchFiles { ref milestone, .. } if !current.server || milestone.is_empty() => {
            anyhow::bail!("choose an open server branch")
        }
        Action::BranchFiles {
            milestone,
            review: Some(review),
        } => {
            let target = hosted::project(Some(&milestone))?;
            let approved = inputs::authorize(&target, Scope::Development, &review)?;
            Reply::message(tf!(
                "{} · {} · authorized {} paths",
                "{} · {} · 已授权 {} 个路径",
                milestone,
                approved.host.ssh,
                approved.pending.len()
            ))
        }
        Action::Preview { .. } | Action::BranchFiles { .. } => {
            let (scope, branch) = match action {
                Action::Preview { scope } => (scope, None),
                Action::BranchFiles { milestone, .. } => (Scope::Development, Some(milestone)),
                _ => unreachable!(),
            };
            review_project(&scope)?;
            let target = branch
                .as_deref()
                .map(|id| hosted::project(Some(id)))
                .transpose()?;
            let preview = inputs::preview(target.as_ref().unwrap_or(&project), scope.clone())?;
            let mut text = tf!(
                "{} · {} · {} · {} files · {} bytes · {} new paths\nExcluded by policy · {}",
                "{} · {} · {} · {} 个文件 · {} 字节 · {} 个新路径\n默认排除 · {}",
                preview.host.ssh,
                preview.host.workdir,
                preview.role,
                preview.files.len(),
                preview.bytes,
                preview.pending.len(),
                preview.excluded.join(", ")
            );
            if let Some(id) = &branch {
                text.insert_str(0, &format!("{id} · "));
            }
            for item in &preview.problems {
                text.push_str(&format!("\n! {item}"));
            }
            for path in &preview.removed {
                text.push_str(&format!("\n− {path}"));
            }
            for (path, entry) in &preview.files {
                let mark = if preview.pending.binary_search(path).is_ok() {
                    "+"
                } else {
                    " "
                };
                text.push_str(&format!(
                    "\n{mark} {path} · {} B · {}",
                    entry.bytes, entry.sha256
                ));
            }
            let review = (preview.problems.is_empty() && !preview.pending.is_empty()).then_some((
                scope,
                preview.review,
                branch,
            ));
            Reply {
                text,
                review,
                jobs: vec![],
            }
        }
        Action::Authorize { scope, review } => {
            review_project(&scope)?;
            let approved = inputs::authorize(&project, scope, &review)?;
            Reply::message(tf!(
                "{} · authorized {} paths for this project",
                "{} · 已授权本项目的 {} 个路径",
                approved.host.ssh,
                approved.pending.len()
            ))
        }
        Action::Audit => {
            ensure!(current.project && !client, "choose a VeriPort project");
            Reply::message(crate::audit::inspect(&project, None).summary())
        }
        Action::Recovery => {
            project_only()?;
            let plan = evidence::recover(&project, None, None, false)?;
            let mut text = tf!(
                "Read-only recovery preview · {} mismatches",
                "只读恢复预览 · {} 个文件不匹配",
                plan.len()
            );
            for d in plan {
                text.push_str(&format!(
                    "\n{} · {} → {} · {}",
                    d.path,
                    d.current.as_deref().unwrap_or("—"),
                    d.expected,
                    d.source
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| t!("original needed", "缺原件").into())
                ));
            }
            Reply::message(text)
        }
        Action::Checkout { milestone } => {
            let copy = hosted::checkout(dir, milestone, false)?;
            Reply::message(tf!(
                "Checked out {} files · {}",
                "已取回 {} 个文件 · {}",
                copy.files.len(),
                copy.base
            ))
        }
        Action::Push => {
            let copy = hosted::push(dir, false)?;
            Reply::message(tf!(
                "Uploaded {} files · {}",
                "已提交 {} 个文件 · {}",
                copy.files.len(),
                copy.base
            ))
        }
        Action::Run {
            unit,
            id,
            milestone,
            question,
        } => {
            jobs::check_id(&id)?;
            let steps = if unit {
                vec![Step::Build, Step::Test]
            } else {
                vec![Step::Build]
            };
            if client {
                Reply::hosted(hosted::schedule(dir, &id, steps, question, milestone)?)
            } else {
                project_only()?;
                if current.server {
                    Reply::hosted(hosted::server_schedule(id, steps, question, milestone)?)
                } else {
                    ensure!(
                        question.is_none() && milestone.is_none(),
                        "use the selected local project"
                    );
                    let remote = current.route.execution.is_some();
                    Reply::status(jobs::build(
                        &project,
                        unit,
                        remote.then_some(id.as_str()),
                        remote,
                    )?)
                }
            }
        }
        Action::Jobs => {
            let jobs = if client || current.server {
                let all = if client {
                    hosted::list(dir)?
                } else {
                    hosted::server_jobs()?
                };
                all.iter().rev().map(server_row).collect()
            } else {
                project_only()?;
                jobs::list(&project)?
                    .iter()
                    .map(Reply::development)
                    .collect()
            };
            Reply {
                jobs,
                text: t!(
                    "Job history · select a job for its current status",
                    "任务历史 · 选择任务核对最新状态"
                )
                .into(),
                review: None,
            }
        }
        Action::Status { id, cancel } => {
            if client || current.server {
                let state = if client {
                    hosted::status(dir, &id, cancel)?
                } else {
                    hosted::server_status(&id, cancel)?
                };
                let mut reply = Reply::hosted(state);
                if cancel && reply.jobs.first().is_some_and(|row| row.active) {
                    reply.text = t!(
                        "Cancellation requested. Refresh to confirm.",
                        "已请求取消，请刷新确认。"
                    )
                    .into();
                }
                reply
            } else {
                project_only()?;
                Reply::status(jobs::query(&project, &id, cancel)?)
            }
        }
    })
}

/// Rust's text diagnostics keep the path relative to the clean checkout.
/// A worker cannot turn a log line into a link to an arbitrary local file.
pub fn diagnostics(text: &str) -> Vec<(String, usize, usize)> {
    let mut found = Vec::new();
    for line in text.lines() {
        let Some(location) = line.trim().strip_prefix("--> ") else {
            continue;
        };
        let mut parts = location.trim().rsplitn(3, ':');
        let Some(column) = parts.next().and_then(|v| v.parse::<usize>().ok()) else {
            continue;
        };
        let Some(line) = parts.next().and_then(|v| v.parse::<usize>().ok()) else {
            continue;
        };
        let Some(path) = parts.next() else { continue };
        let path = path.strip_prefix("./").unwrap_or(path);
        if line > 0 && column > 0 && path.ends_with(".rs") && storage::relative(path).is_ok() {
            let item = (path.to_owned(), line, column);
            if !found.contains(&item) {
                found.push(item);
            }
            if found.len() == 12 {
                break;
            }
        }
    }
    found
}

pub fn diagnostic_path(dir: &Path, rel: &str) -> Result<std::path::PathBuf> {
    let path = storage::check_path(dir, rel)?;
    ensure!(
        rel.ends_with(".rs") && path.is_file(),
        "invalid Rust source"
    );
    inputs::source(rel)?;
    let route = environment::route(dir)?;
    if route.scheduler.is_some() {
        let copy =
            hosted::workcopy(dir)?.ok_or_else(|| anyhow::anyhow!("check out the project first"))?;
        ensure!(
            copy.files.contains_key(rel),
            "file is not in this work copy"
        );
    } else {
        ensure!(
            inputs::audit_sources(dir)?.files.contains(rel),
            "file is not a declared source"
        );
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn compiler_locations_are_local_source_only() {
        assert_eq!(super::diagnostics(" --> src/包含 空格.rs:7:10\n --> ../../other.rs:3:5\n --> C:/outside.rs:5:7\n --> src/a.exe:1:2\n --> /root/main.rs:1:2"),
            vec![("src/包含 空格.rs".into(),7,10)]);
    }
}
