use anyhow::Result;
use clap::{Args, Subcommand};
use std::process::ExitCode;
use veriport_core::{
    jobs::{self, BuildResult, Phase, Status},
    Project,
};

#[derive(Args)]
pub struct Build {
    /// Submit and return the job number without waiting for completion
    #[arg(long)]
    pub detach: bool,
    /// Repeat an identical request idempotently
    #[arg(long)]
    pub id: Option<String>,
}

#[derive(Subcommand)]
pub enum Jobs {
    List,
    Status {
        id: String,
        #[arg(long)]
        wait: bool,
    },
    Cancel {
        id: String,
    },
}

pub fn run(project: &Project, cmd: Jobs) -> Result<ExitCode> {
    let state = match cmd {
        Jobs::List => {
            println!("{}", serde_json::to_string_pretty(&jobs::list(project)?)?);
            return Ok(ExitCode::SUCCESS);
        }
        Jobs::Status { id, wait } => {
            if wait {
                jobs::wait(project, &id)?
            } else {
                jobs::query(project, &id, false)?
            }
        }
        Jobs::Cancel { id } => {
            let status = jobs::query(project, &id, true)?;
            if matches!(status.phase, Phase::Running | Phase::Queued) {
                jobs::wait(project, &id)?
            } else {
                status
            }
        }
    };
    print_status(&state)
}

fn print_status(state: &Status) -> Result<ExitCode> {
    println!("{}", serde_json::to_string_pretty(state)?);
    Ok(
        if matches!(state.phase, Phase::Failed | Phase::Unknown | Phase::Stale)
            || state.result["success"] == false
        {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        },
    )
}
pub fn build(project: &Project, cmd: Build, unit: bool) -> Result<ExitCode> {
    let status = jobs::build(project, unit, cmd.id.as_deref(), cmd.detach)?;
    if cmd.detach || status.phase != Phase::Completed {
        return print_status(&status);
    }
    let result: BuildResult = serde_json::from_value(status.result)?;
    println!(
        "{} · {} · {} · {}",
        status.id, status.target, result.platform, result.compiler
    );
    print!("{}", result.stdout);
    eprint!("{}", result.stderr);
    Ok(if result.success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
