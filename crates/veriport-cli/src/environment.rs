use anyhow::{bail, Result};
use clap::{Args, Subcommand};
use std::{path::Path, process::ExitCode};
use veriport_core::{
    environment::{self, Host, Preset},
    inputs::{self, Scope},
    Project,
};

#[derive(Subcommand)]
pub enum Env {
    /// Set up a preset for this project. Host arguments are system SSH aliases
    Configure {
        #[arg(value_parser=["local","windows-linux","hosted"])]
        preset: String,
        #[arg(long)]
        execution: Option<String>,
        #[arg(long)]
        scheduler: Option<String>,
        #[arg(long)]
        evaluator: Option<String>,
        #[arg(long, default_value = "default")]
        workdir: String,
        #[arg(long, default_value = "default")]
        scheduler_dir: String,
        #[arg(long, default_value = "default")]
        evaluator_dir: String,
        #[arg(long, default_value = "required")]
        sandbox: String,
        #[arg(long, default_value = "linux")]
        platform: String,
        #[arg(long, default_value_t = 2)]
        parallel: usize,
        #[arg(long, default_value_t = 1800)]
        timeout: u64,
    },
    /// Select a named profile from environments.yaml, or local to reset
    Use {
        profile: String,
    },
    Show,
    /// Print the approved public contract fingerprint for evaluator provisioning
    Identity,
    /// Probe each selected role. No project files are sent
    Check,
    /// Show the exact files, hashes and destination before authorizing them
    Preview(What),
    /// Permit the reviewed paths for that project and destination
    Authorize {
        review: String,
        #[command(flatten)]
        what: What,
    },
}

#[derive(Args)]
pub struct What {
    #[command(flatten)]
    selection: crate::Selection,
    #[arg(long = "for", default_value = "development")]
    scope: String,
    /// Public fixture directory for a capture
    #[arg(long)]
    input: Option<String>,
}
impl What {
    fn scope(&self, project: &Project) -> Result<Scope> {
        if self.scope != "validate" && !self.selection.with_controls.is_empty() {
            bail!("--with-controls requires --for validate")
        }
        Ok(match self.scope.as_str() {
            "development" => Scope::Development,
            "build" => Scope::Build,
            "test" => Scope::Test,
            "eval" => Scope::Eval,
            "evaluation" | "submit" => Scope::Evaluation,
            "capture" => Scope::Capture(
                self.input
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("provide --input tests/fixtures/..."))?,
            ),
            "crosscheck" => Scope::Crosscheck,
            "dry-run" => Scope::DryRun,
            "bench" => Scope::Bench,
            "hosted" => Scope::Sources,
            "validate" => {
                use veriport_core::eval::validation;
                let selected = if self.selection.with_controls.is_empty() {
                    validation::declarations(project, self.selection.milestone.as_deref())?
                } else {
                    validation::declarations_many(project, &self.selection.ids())?
                };
                Scope::Validate(validation::files(project, &selected)?)
            }
            other => bail!("unknown operation {other}"),
        })
    }
}

pub fn run(dir: &Path, cmd: &Env) -> Result<ExitCode> {
    let root = Project::find_root(dir).unwrap_or_else(|| dir.to_owned());
    let mut ok = true;
    let value = match cmd {
        Env::Show => serde_json::to_value(environment::route(&root)?)?,
        Env::Identity => {
            let project = Project::discover(&root)?;
            veriport_core::lock::require_intact(&project)?;
            let digest = veriport_core::attest::contract_hash(&project)?;
            if digest.is_empty() {
                bail!("approve the contract first")
            }
            serde_json::json!({"contract":digest,"evidence":inputs::evidence_hash(&project)?})
        }
        Env::Check => {
            let result = environment::check(&root)?;
            ok = result.iter().all(|c| c.problems.is_empty());
            serde_json::to_value(result)?
        }
        Env::Use { profile } => serde_json::to_value(environment::select(&root, profile)?)?,
        Env::Configure {
            preset,
            execution,
            scheduler,
            evaluator,
            workdir,
            scheduler_dir,
            evaluator_dir,
            sandbox,
            platform,
            parallel,
            timeout,
        } => {
            let host = |id: &Option<String>, dir: &str| {
                id.clone().map(|ssh| Host {
                    ssh,
                    workdir: dir.into(),
                    parallel: *parallel,
                    timeout_secs: *timeout,
                    platform: platform.clone(),
                    ..Default::default()
                })
            };
            serde_json::to_value(environment::configure(
                &root,
                Preset {
                    preset: preset.clone(),
                    execution: host(execution, workdir),
                    scheduler: host(scheduler, scheduler_dir),
                    evaluator: host(evaluator, evaluator_dir),
                    sandbox: sandbox.clone(),
                },
            )?)?
        }
        Env::Preview(what) => {
            let project = if what.scope == "hosted" {
                Project { root: root.clone() }
            } else {
                Project::discover(dir)?
            };
            let review = inputs::preview(&project, what.scope(&project)?)?;
            ok = review.problems.is_empty();
            serde_json::to_value(review)?
        }
        Env::Authorize { what, review } => {
            let project = if what.scope == "hosted" {
                Project { root: root.clone() }
            } else {
                Project::discover(dir)?
            };
            let approved = inputs::authorize(&project, what.scope(&project)?, review)?;
            serde_json::json!({"destination":approved.host.ssh,"approved":approved.pending.len(),"role":approved.role})
        }
    };
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
