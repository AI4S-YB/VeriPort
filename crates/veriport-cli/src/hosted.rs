use anyhow::Result;
use clap::Subcommand;
use std::{path::Path, process::ExitCode};
use veriport_core::{
    hosted::{self, Step},
    jobs,
};

#[derive(Subcommand)]
pub enum Hosted {
    /// Run the scheduler as a foreground Linux service
    Serve,
    /// Open an SSH tunnel and print a one-time Web URL. Ctrl+C disconnects
    Connect,
    /// Copy just the declared sources into a new or clean local work copy
    Checkout {
        #[arg(long)]
        milestone: Option<String>,
        /// Apply deletions from the server to this clean local copy
        #[arg(long)]
        delete: bool,
    },
    /// Apply the authorized source changes to the same server baseline
    Push {
        /// Also send deletions of files present at checkout
        #[arg(long)]
        delete: bool,
    },
    /// Queue sequential steps on the server, independent of this client
    Schedule {
        /// Comma-separated build,test,eval,crosscheck,bench,submit,report
        #[arg(long, default_value = "build,test")]
        steps: String,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        milestone: Option<String>,
        /// Wait for the researcher to answer a named question
        #[arg(long)]
        after_question: Option<String>,
    },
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

pub fn run(dir: &Path, action: &Hosted) -> Result<ExitCode> {
    let mut success = true;
    let data = match action {
        Hosted::Serve => {
            #[cfg(unix)]
            {
                crate::web::scheduler()?;
                return Ok(ExitCode::SUCCESS);
            }
            #[cfg(not(unix))]
            anyhow::bail!("use hosted connect on Windows; hosted serve runs on Linux")
        }
        Hosted::Connect => {
            use std::io::Write;
            let mut tunnel = hosted::connect(dir)?;
            println!("{}", tunnel.link);
            std::io::stdout().flush()?;
            tunnel.wait()?;
            return Ok(ExitCode::SUCCESS);
        }
        Hosted::Checkout { milestone, delete } => {
            serde_json::to_value(hosted::checkout(dir, milestone.clone(), *delete)?)?
        }
        Hosted::Push { delete } => serde_json::to_value(hosted::push(dir, *delete)?)?,
        Hosted::Schedule {
            steps,
            id,
            milestone,
            after_question,
        } => {
            let id = id.clone().map_or_else(jobs::new_id, Ok)?;
            eprintln!("VeriPort · hosted · {id}");
            let steps = steps
                .split(',')
                .map(Step::parse)
                .collect::<Result<Vec<_>>>()?;
            serde_json::to_value(hosted::schedule(
                dir,
                &id,
                steps,
                after_question.clone(),
                milestone.clone(),
            )?)?
        }
        Hosted::List => serde_json::to_value(hosted::list(dir)?)?,
        Hosted::Status { id, wait } => loop {
            let state = hosted::status(dir, id, false)?;
            if !wait || state.phase.terminal() {
                success = !state.phase.terminal() || state.phase == hosted::Phase::Completed;
                break serde_json::to_value(state)?;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        },
        Hosted::Cancel { id } => serde_json::to_value(hosted::status(dir, id, true)?)?,
    };
    println!("{}", serde_json::to_string_pretty(&data)?);
    Ok(if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
