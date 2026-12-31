mod branch;
mod environment;
mod hosted;
mod jobs;
mod history;
#[cfg(unix)]
mod web;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use veriport_core::accepted::{self, Judged};
use veriport_core::attest::{self, Attestation, Trust};
use veriport_core::eval::{EvalOutcome, Layer};
use veriport_core::events::{self, actor_label, EvalBrief, Group};
use veriport_core::findings::{self, Class};
use veriport_core::guard::{self, Decision, HookInput};
use veriport_core::history::{self as snapshots, Kind as Moment};
use veriport_core::report::{self, status_label, Summary, Verdict};
use veriport_core::worth::{self, Gate};
use veriport_core::lang::{self, Lang};
use veriport_core::{t, tf};
use veriport_core::{advice, bench, branches, checks, corpus, crosscheck, decide, effort, inquiry, launch, lock, owners, refissue, retro, shadow, steady, template, tidy, Project};

#[derive(Parser)]
#[command(name = "veriport", version, about = "Verifiably rewrite existing scientific software in Rust")]
struct Cli {
    /// Project directory; defaults to the current directory
    #[arg(short = 'C', long = "dir", global = true, default_value = ".")]
    dir: PathBuf,

    /// Language of the command line: en (default) or zh. Also read from VERIPORT_LANG.
    /// The language of validation/REPORT.md is a separate, per-project setting: see `veriport lang`
    #[arg(long, global = true, value_name = "en|zh")]
    lang: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum RaiseKind {
    Research,
    Engineering,
    Evaluation,
}

impl RaiseKind {
    fn record(self, project: &Project, milestone: Option<&str>, question: &str, options: &str, related: &str) -> Result<()> {
        let (kind, title) = match self {
            Self::Research => {
                let id = veriport_core::rulings::ask(project, milestone, question, options, related)?;
                println!("{id}");
                return Ok(());
            }
            Self::Engineering => ("engineering", t!("Engineering follow-up", "工程排查")),
            Self::Evaluation => ("evaluation", t!("Before independent submission", "独立评估前准备")),
        };
        if question.trim().is_empty() || !options.is_empty() {
            bail!("{}", t!("Give the next action without --options. Decisions use --kind research.", "请说明下一步工作并去掉 --options。需要研究者决定时使用 --kind research。"));
        }
        if let Some(id) = milestone {
            anyhow::ensure!(project.milestones()?.iter().any(|m| m.id == id), "invalid milestone {id}");
        }
        events::append(project, events::Event {
            kind: kind.into(),
            actor: events::current_actor(project),
            title: milestone.map_or_else(|| title.to_owned(), |id| format!("[{id}] {title}")),
            detail: [question.trim(), related.trim()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n"),
            ..Default::default()
        })?;
        println!("{}", tf!("Recorded in the timeline ({title}). No ruling requested.", "已写入时间线（{title}），无需裁决。"));
        Ok(())
    }
}

/// A prepared handoff and any additional control manifests to review with it.
#[derive(clap::Args)]
struct Selection {
    #[arg(long)]
    milestone: Option<String>,
    /// Include these prepared science-only milestones in the same validation and seal
    #[arg(long, requires = "milestone", value_delimiter = ',', value_name = "ID,ID")]
    with_controls: Vec<String>,
}

impl Selection {
    fn ids(&self) -> Vec<String> {
        self.milestone.iter().chain(&self.with_controls).cloned().collect()
    }
}

fn suggest_controls(project: &Project, id: &str) {
    match veriport_core::evidence::suggest_controls(project, id) {
        Ok(ids) if !ids.is_empty() => {
            let others = ids.join(",");
            eprintln!("{}", tf!(
                "Review the related controls with veriport validate --milestone {id} --with-controls {others}. If appropriate, seal with the same selection. This leaves their remaining acceptance work pending.",
                "可用 veriport validate --milestone {id} --with-controls {others} 联合核验相关对照。核实后按相同范围封存，后续里程碑仍需补齐各自的验收。"
            ));
        }
        Err(e) => eprintln!("{}", tf!("Cannot inspect related controls ({e})", "未能检查相关对照（{e}）")),
        _ => {}
    }
}

#[derive(Subcommand)]
enum Command {
    /// Connect to the server scheduler, exchange source files and run jobs
    Hosted { #[command(subcommand)] action:hosted::Hosted },
    /// Select, probe or authorize an execution environment
    Env {
        #[command(subcommand)]
        action: environment::Env,
    },
    /// Private binary protocol over SSH
    #[command(hide = true)]
    Worker,
    #[command(hide = true)]
    WorkerProcess { kind:String, id:String },
    /// Compile a clean snapshot on the configured execution host
    Build(jobs::Build),
    /// Execute the declared unit test command on a clean snapshot
    Test(jobs::Build),
    /// Inspect or cancel persistent SSH jobs
    Jobs { #[command(subcommand)] action: jobs::Jobs },
    /// Lay out the template repository in the directory; existing files are not overwritten
    Init {
        /// The user's request in their own words, e.g. "rewrite fastx_trimmer in Rust"
        #[arg(long, default_value = "")]
        request: String,
        /// Language of validation/REPORT.md: en, zh, or auto (the language of the request)
        #[arg(long, default_value = "auto", value_name = "auto|en|zh")]
        report_lang: String,
    },
    /// Show or set the language of validation/REPORT.md for this project
    Lang {
        /// en or zh; omit to show the current setting
        language: Option<String>,
    },
    /// Approve and lock the contract for the first time
    Approve {
        /// Who approves; use auto for an automated workflow with no one confirming
        #[arg(long, default_value = "auto")]
        by: String,
    },
    /// Relock after the researcher changes the contract or the acceptance criteria (agents must not run this)
    Relock {
        /// The researcher's name
        #[arg(long)]
        by: String,
    },
    /// Seal newly added reference results and acceptance checks
    Seal(Selection),
    /// Check the reference against metamorphic relations before sealing
    Validate(Selection),
    /// Move an old question to the timeline or restore it, without recording a decision
    RouteQuestion {
        id: String,
        #[arg(long, value_enum)]
        kind: RaiseKind,
    },
    /// Reserve a research question ID, or record work in the timeline without requesting a ruling
    Raise {
        question:String,
        #[arg(long, value_enum, default_value = "research")]
        kind: RaiseKind,
        #[arg(long)] milestone:Option<String>,
        #[arg(long,default_value="")] options:String,
        #[arg(long,default_value="")] related:String,
    },
    /// Hand off completed case and probe declarations for one milestone
    Prepare {
        milestone: String,
        #[arg(long = "file", required = true)]
        files: Vec<String>,
    },
    /// Inspect current code and evaluation risks without changing the project
    Supervise {
        #[arg(long)]
        json: bool,
    },
    /// Inspect migration blockers, historical results and backup coverage offline
    Audit {
        #[arg(long)]
        from: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Export hash-verified public evidence to a new directory outside the project
    BackupEvidence {
        #[arg(long)]
        to: PathBuf,
    },
    /// Preview or restore original bytes while keeping the existing lock
    Recover {
        /// Complete an empty, interrupted Git for Windows initialization, keeping all existing files
        #[arg(long, conflicts_with_all = ["milestone", "from"])]
        git: bool,
        #[arg(long, conflicts_with = "apply")]
        dry_run: bool,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        milestone: Option<String>,
        /// Optional backup root with matching relative paths
        #[arg(long)]
        from: Option<std::path::PathBuf>,
    },
    /// Verify that locked files are unchanged; exits with status 1 if any changed
    Check,
    /// Summary of milestones and findings
    Status,
    /// Generate validation/REPORT.md
    Report {
        /// Exit with status 1 unless the verdict is "meets the contract"; for CI
        #[arg(long)]
        gate: bool,
        /// Write this report in en or zh instead of the project's report language
        #[arg(long, value_name = "en|zh")]
        language: Option<String>,
    },
    /// Detect Claude Code, veriport, the plugin directory, the model gateway and the available models (need not run inside a project)
    Doctor {
        /// Address of the model gateway
        #[arg(long, default_value_t = launch::default_gateway())]
        gateway: String,
    },
    /// Open VeriPort in the browser: set up, start a port, watch it and decide, all on one page. For Linux and WSL; -C chooses the working directory
    Web {
        /// Port on this computer; by default the first free one from 3426
        #[arg(long)]
        port: Option<u16>,
        /// Print the link only, do not open a browser
        #[arg(long)]
        no_open: bool,
    },
    /// Hold the terminal of a run started from the desktop app (used internally)
    #[command(hide = true)]
    TtyHost,
    /// Drive a headless pi run over its RPC protocol (used internally)
    #[command(hide = true)]
    Drive,
    /// Write the periodic progress report of a run (used internally)
    #[command(hide = true)]
    Narrate,
    /// Launch a port: headless Claude Code loads the plugin, starts from /veriport:port and runs in the background. -C is the working directory
    Launch {
        /// One sentence, e.g. "rewrite fastx_trimmer in Rust". With --after it may be left out: the request suggested by that run's review is used
        #[arg(long, required_unless_present = "after")]
        request: Option<String>,
        /// Start the next round of a run that ended without meeting its contract: the new supervisor gets a handoff with its facts and its review (see runs review)
        #[arg(long, value_name = "RUN")]
        after: Option<String>,
        /// The agent that does the work: pi (default, https://pi.dev) or claude (Claude Code)
        #[arg(long, default_value = launch::AGENTS[0])]
        agent: String,
        /// Model of the main session, written as in the list from veriport doctor; optional with your own login
        #[arg(long, default_value = "")]
        model: String,
        /// Model of the role agents; defaults to the main session's model
        #[arg(long, default_value = "")]
        subagent_model: String,
        /// Model of one role, e.g. implementer=deepseek/deepseek-flash; repeat for other roles (profiler, spec-writer, validator, implementer, auditor, reviewer, triager, perf)
        #[arg(long = "role-model", value_name = "ROLE=MODEL", value_parser = role_model)]
        role_models: Vec<(String, String)>,
        /// Model that reports every 10 minutes how far the project is, separately from the agent; defaults to the main session's model, off turns it off. Needs the gateway
        #[arg(long, default_value = "")]
        summary_model: String,
        /// Thinking level: off, low, medium, high, max… as far as the model offers it. For one model write MODEL=LEVEL; repeat for others. Default: what the gateway says the model supports. This and the next two apply to pi through the gateway
        #[arg(long, value_name = "[MODEL=]LEVEL")]
        thinking: Vec<String>,
        /// Context window in tokens, e.g. 200k; for one model MODEL=TOKENS. Default: the model's own
        #[arg(long, value_name = "[MODEL=]TOKENS")]
        context: Vec<String>,
        /// Most tokens in one response, e.g. 32k; for one model MODEL=TOKENS. Default: the model's own, up to 64000
        #[arg(long, value_name = "[MODEL=]TOKENS")]
        max_output: Vec<String>,
        /// Address of the model gateway
        #[arg(long, default_value_t = launch::default_gateway())]
        gateway: String,
        /// Bypass the gateway and use the agent's own login and configuration (pi's or Claude Code's)
        #[arg(long)]
        own_login: bool,
        /// acceptEdits (default, trial run: commands are not executed, except veriport's own with pi, and the workflow stops early) | bypassPermissions (real run: commands run without confirmation)
        #[arg(long, default_value = launch::PERMISSION_MODES[0])]
        permission_mode: String,
        /// Time limit in hours; 0 means no limit
        #[arg(long, default_value_t = 3.0)]
        max_hours: f64,
        /// Time limit in minutes for one call of a role agent; 0 means no limit. When it is reached the agent hands over what it has, and the supervisor decides how to go on
        #[arg(long, value_name = "N", default_value_t = effort::ROLE_MINUTES)]
        role_minutes: u32,
        /// Stop once the contract is drafted and wait for you to approve it (veriport approve --by <name>, or the Decisions page of the app)
        #[arg(long)]
        confirm_contract: bool,
        /// How many milestones may be worked on at the same time, each on its own git branch; any number from 1 up. More finish sooner and use up the model quota faster
        #[arg(long, value_name = "N", default_value_t = branches::DEFAULT_PARALLEL, value_parser = positive)]
        parallel: usize,
    },
    /// List the runs started from this working directory; runs stop <id> stops one, runs delete <id> removes one
    Runs {
        #[command(subcommand)]
        command: Option<RunsCommand>,
    },
    /// Whether the rewrite is worth doing: the first gate of the workflow. Without a subcommand, shows the assessment and the state of the gate; returns non-zero when the workflow should stop
    Worth {
        #[command(subcommand)]
        command: Option<WorthCommand>,
    },
    /// Thickness of the acceptance list: how thick a list was passed. Can be compared side by side with other ports of the same reference software
    Thickness {
        /// Other project directories to compare side by side (repeatable)
        #[arg(long)]
        against: Vec<PathBuf>,
    },
    /// Probe library: probe inputs shared by the ports of the same reference software
    Corpus {
        #[command(subcommand)]
        command: CorpusCommand,
    },
    /// Findings
    Finding {
        #[command(subcommand)]
        command: FindingCommand,
    },
    /// Set a milestone's status: pending | in_progress | passed | blocked
    Milestone { id: String, status: String },
    /// Increment the iteration counter
    Tick,
    /// Run the reference software and save its output as a reference result (with time, memory and stage counts)
    Capture {
        /// Input data directory, relative to the project root
        #[arg(long)]
        input: String,
        /// New directory to save the reference result in, e.g. tests/oracle/dev-small
        #[arg(long)]
        out: String,
        /// Exit code the reference software should return on this input. Nothing is saved if it differs
        #[arg(long, default_value_t = 0)]
        expect_exit: i32,
        /// Run the reference software only once. By default it runs twice, so that output it does not reproduce itself
        /// is found before a case is sealed; use this only when one run takes many minutes
        #[arg(long)]
        once: bool,
        /// Record the installed reference program hash for isolated replay
        #[arg(long)]
        replayable: bool,
        /// Command that runs the reference software; {input} and {out} are available. Its stdout, stderr and exit code
        /// are saved as {out}/stdout.txt, stderr.txt and exit_code.txt
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Run the five-layer validation in place (for development; the result is unsigned and is not an independent evaluation)
    Eval {
        /// auto | none | sandbox-exec | bwrap
        #[arg(long, default_value = "auto")]
        sandbox: String,
        /// Keep the evaluation's temporary directory for troubleshooting
        #[arg(long)]
        keep: bool,
    },
    /// Cross-check: on inputs outside the acceptance list, compare against the shadow implementation; the reference software adjudicates disagreements
    Crosscheck {
        /// Directory of the shadow implementation (the copy created by veriport shadow). Without it, the implementation is compared directly with the reference software
        #[arg(long)]
        peer: Option<PathBuf>,
        /// Random seed: the same seed generates the same inputs
        #[arg(long, default_value_t = 20261223)]
        seed: u64,
        /// How many inputs each mutating probe generates; defaults to the probe's own count
        #[arg(long)]
        count: Option<usize>,
        /// Run only these probes (repeatable). A partial run does not satisfy the contract's cross-check requirement
        #[arg(long)]
        probe: Vec<String>,
        /// auto | none | sandbox-exec | bwrap
        #[arg(long, default_value = "auto")]
        sandbox: String,
        /// Do not minimize the disagreeing inputs
        #[arg(long)]
        no_minimize: bool,
        /// Dry run: run only the reference command of each probe (the first input by default; --count N samples the first N) and create no records. Use it to check how the probes are written before sealing them
        #[arg(long)]
        dry_run: bool,
        /// Keep the temporary directory for troubleshooting
        #[arg(long)]
        keep: bool,
    },
    /// Run the benchmarks: time, peak memory, hardware counters and per-stage time, compared with the baselines and the previous version of the code (performance evidence; does not count toward the verdict)
    Bench {
        /// Run only these benchmarks (repeatable)
        #[arg(long)]
        bench: Vec<String>,
        /// Override the repeat count declared by each benchmark
        #[arg(long)]
        repeat: Option<usize>,
        /// Skip the baselines and measure only the implementation
        #[arg(long)]
        no_baselines: bool,
        /// Keep the temporary directory for troubleshooting
        #[arg(long)]
        keep: bool,
    },
    /// Advice after reproduction
    Advice {
        #[command(subcommand)]
        command: AdviceCommand,
    },
    /// The researcher's decisions: reference software issues (R), advice (A), classification of findings (F), pending decisions (Q). Only the researcher may run this
    Decide {
        /// Id, e.g. R0001, A0002, F0011, Q5, QM3-1
        id: String,
        /// Issue: keep (stay consistent) | fix (correct it, deviating from the reference) | upstream (stay consistent and report upstream); advice: accept | decline;
        /// finding: acceptable | reference-defect | bug; pending decision: the chosen option, recorded verbatim
        #[arg(long)]
        decision: String,
        /// The researcher's own name
        #[arg(long)]
        by: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Ask about a decision before making it: a read-only agent looks into the files and answers. Without a question, show what was asked. Only the researcher may run this
    Ask {
        /// Id, e.g. F0001, Q5, R0001, A0002, W
        id: String,
        /// The question, in your own words
        question: Option<String>,
    },
    /// Issues in the reference software itself: suspected bugs reproduced as they are, hard-coded assumptions (recorded only; the decision is left to the researcher)
    Issue {
        #[command(subcommand)]
        command: IssueCommand,
    },
    /// Create a working copy for the shadow implementation (without implementation code); if the copy exists, sync additions to the acceptance evidence into it
    Shadow {
        /// Directory of the copy, outside the project directory
        target: PathBuf,
    },
    /// Submit the current code to the independent evaluation environment and fetch the signed attestation
    Submit {
        /// SSH address of the evaluation server; defaults to the one in veriport/evaluator.yaml
        #[arg(long)]
        ssh: Option<String>,
        /// Directory where the evaluator keeps the acceptance evidence; defaults to the one in veriport/evaluator.yaml
        #[arg(long)]
        remote: Option<String>,
    },
    /// Evaluator side: receive a submission on stdin, evaluate it and write the signed attestation to stdout (agents must not run this)
    Evaluate {
        /// Directory where the evaluator keeps the acceptance evidence and the holdout data
        #[arg(long)]
        evidence: PathBuf,
        /// Signing key; defaults to ~/.config/veriport/evaluator.key
        #[arg(long)]
        key: Option<PathBuf>,
        #[arg(long, default_value = "auto")]
        sandbox: String,
    },
    /// Evaluator side: generate a signing key and print the public key (agents must not run this)
    Keygen {
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// Event log: who did what and when
    Log {
        /// Show only this many of the most recent events
        #[arg(long)]
        limit: Option<usize>,
        /// Show only one kind: eval (evaluations) | denied (blocked) | agent (role delegation)
        #[arg(long)]
        only: Option<String>,
    },
    /// Milestones worked on side by side, each in its own git worktree. Without a subcommand: what is open, what can start, what is waiting
    Branch {
        #[command(subcommand)]
        command: Option<branch::BranchCommand>,
    },
    /// Snapshots of the project, taken automatically: what changed and when. With one id, the files changed in that snapshot; with two, the files changed between them
    History {
        /// A snapshot (its first characters are enough)
        from: Option<String>,
        /// Compare with this snapshot
        to: Option<String>,
        /// Show only the files changed since the last snapshot
        #[arg(long, conflicts_with = "from")]
        changes: bool,
        /// Show the checks that used to pass and fail now: between which two snapshots each broke, and what changed in the implementation
        #[arg(long, conflicts_with_all = ["from", "changes"])]
        regressions: bool,
        /// How many snapshots to list; 0 lists them all
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Put the implementation back as it was in a snapshot. The acceptance criteria, the decisions, the findings and the event log stay as they are now. Only the researcher may run this
    Rollback {
        /// Id of the snapshot, see veriport history
        snapshot: String,
        /// Only show which files would change
        #[arg(long)]
        dry_run: bool,
    },
    /// For the hook that runs before an agent's tool call: reads the call from stdin and exits with status 2 to deny it
    Guard,
}

#[derive(Subcommand)]
enum CorpusCommand {
    /// What the library holds, what can be imported, and what in this project is not in the library yet. Exits with status 1 when there are entries to import
    Status {
        /// Which shelf of the library; defaults to the reference software's name in the contract
        #[arg(long)]
        shelf: Option<String>,
        /// Which local probe to apply as the template
        #[arg(long)]
        like: Option<String>,
        /// File name mapping, as NAME_IN_LIBRARY=NAME_IN_PROJECT (repeatable)
        #[arg(long)]
        map: Vec<String>,
    },
    /// Store this project's probe inputs and the disagreeing inputs minimized by the cross-check in the probe library
    Export {
        /// Which shelf of the library; defaults to the reference software's name in the contract
        #[arg(long)]
        shelf: Option<String>,
        /// Size limit of a single input directory, in MB
        #[arg(long, default_value_t = 8)]
        max_mb: u64,
    },
    /// Import inputs left in the library by other ports into this project and generate new probes (run by the validator; then dry-run and seal)
    Import {
        /// Which shelf of the library; defaults to the reference software's name in the contract
        #[arg(long)]
        shelf: Option<String>,
        /// Which local probe to apply as the template; chosen automatically if omitted
        #[arg(long)]
        like: Option<String>,
        /// File name mapping, as NAME_IN_LIBRARY=NAME_IN_PROJECT (repeatable)
        #[arg(long)]
        map: Vec<String>,
        /// Maximum number of inputs generated for a mutating entry. Every input of an imported probe runs the reference software, so the default is small
        #[arg(long, default_value_t = 20)]
        max_count: usize,
    },
}

#[derive(Subcommand)]
enum AdviceCommand {
    /// Create an advice item and print its file path; fill in the body in the file afterwards
    New {
        #[arg(long)]
        title: String,
        /// performance | correctness | scope | usability | maintenance
        #[arg(long, default_value = "performance")]
        kind: String,
        /// Whether doing it changes the output under default usage: no (unchanged, still consistent with the reference software) | yes (changes) | unknown
        #[arg(long, default_value = "unknown")]
        changes_results: String,
        /// Basis: benchmark ids, finding ids, or the source in a paper or an existing implementation
        #[arg(long)]
        basis: String,
        /// Expected gain
        #[arg(long, default_value = "")]
        gain: String,
        /// Cost and risk
        #[arg(long, default_value = "")]
        cost: String,
    },
    /// List all advice
    List,
}

#[derive(Subcommand)]
enum IssueCommand {
    /// Create a record and print its file path; fill in the body in the file afterwards
    New {
        #[arg(long)]
        title: String,
        /// bug | assumption | inconsistency | fragile | other
        #[arg(long, default_value = "other")]
        kind: String,
        /// Evidence: the reference software's actual output (a path under tests/oracle/) or a source location
        #[arg(long)]
        evidence: String,
        /// Impact: who is affected, and under what conditions
        #[arg(long)]
        impact: String,
        /// Whether scientific results are affected in normal use: yes | no | unknown
        #[arg(long, default_value = "unknown")]
        affects_results: String,
        /// How the port handles it now: reproduced | excluded
        #[arg(long, default_value = "reproduced")]
        handling: String,
        /// Ids of related pending decisions, findings and advice
        #[arg(long, default_value = "")]
        related: String,
    },
    /// List all records
    List,
}

#[derive(Subcommand)]
enum FindingCommand {
    /// Show the identity and extent of each currently failed check
    Checks,
    /// Link a review to individual checks. This never approves a difference
    Link {
        id:String,
        #[arg(long="check",required=true)]
        checks:Vec<String>,
    },
    /// Create a finding
    New {
        #[arg(long)]
        title: String,
        /// bug | untriaged | reference-defect | acceptable | optimization | uncovered
        #[arg(long, default_value = "untriaged")]
        class: String,
    },
    /// List all findings
    List,
}

#[derive(Subcommand)]
enum RunsCommand {
    /// Stop a run that is still running (only works for processes started from here)
    Stop { id: String },
    /// Say something to the supervisor of a running pi run; it reads it after its current step
    Say { id: String, text: String },
    /// Review a run that has ended: what happened, what was learned, and a request for the next round. Written once automatically when a run of 10 minutes or more ends without meeting its contract; otherwise this asks the supervisor's model once
    Review {
        id: String,
        /// Write it again even if there is one
        #[arg(long)]
        again: bool,
    },
    /// Delete a task that is no longer running: its record goes to the trash, and with --project its folders too
    Delete {
        id: String,
        /// Also move this project of the task to the trash, with its second implementation and milestone branches (repeatable)
        #[arg(long = "project", value_name = "DIR")]
        projects: Vec<PathBuf>,
        /// Only show what the task left behind and how large it is
        #[arg(long)]
        dry_run: bool,
    },
    /// Delete the build cache (target/) of the projects a task worked on. This is not moved to the trash; compiling again brings it back
    Clean { id: String },
}

fn print_detection(detection: &launch::Detection) {
    let tool = |name: &str, tool: &launch::Tool| match &tool.path {
        Some(path) => println!("✓ {name:<12} {}  {}", tool.version, path.display()),
        None => println!("{}", tf!("✗ {name:<12} not found", "✗ {name:<12} 没有找到")),
    };
    match detection.too_old("pi") {
        Some(problem) => println!("✗ {:<12} {problem}", "pi"),
        None => tool("pi", &detection.pi),
    }
    tool("Claude Code", &detection.claude);
    tool("veriport", &detection.veriport);
    tool("git", &detection.git);
    println!("  {:<12} {}", t!("Local tools", "本机工具"), detection.host.summary());
    if detection.git.path.is_none() {
        println!("{}", tf!("    needed for the project's history: {}", "    项目的历史版本要用它：{}", snapshots::how_to_install()));
    }
    match &detection.plugin {
        Some(dir) => println!("✓ {:<12} {}", t!("plugin dir", "插件目录"), dir.display()),
        None => println!("{}", tf!("✗ {:<12} not found (VERIPORT_PLUGIN_DIR)", "✗ {:<12} 没有找到（VERIPORT_PLUGIN_DIR）", t!("plugin dir", "插件目录"))),
    }
    let gateway = &detection.gateway;
    if gateway.reachable {
        println!("{}", tf!("✓ {:<12} {}, {} models", "✓ {:<12} {}，{} 个模型", t!("gateway", "模型网关"), gateway.url, gateway.models.len()));
        for model in &gateway.models {
            println!("    {}{}", model.id, if model.blocked { t!("    excluded", "    已排除") } else { "" });
        }
    } else {
        println!("{}", tf!("✗ {:<12} {} unreachable: {}", "✗ {:<12} {} 连不上：{}", t!("gateway", "模型网关"), gateway.url, gateway.problem));
        println!("{}", t!("    Without a gateway you can still run with your own Claude Code login: veriport launch --own-login", "    没有网关也可以用自己的 Claude Code 登录运行：veriport launch --own-login"));
    }
    if !detection.blocked.is_empty() {
        println!("{}", tf!("Excluded models (blocked_models): {}", "排除的模型（blocked_models）：{}", detection.blocked.join(t!(", ", "、"))));
    }
}

/// 任务留下了什么，各占多大。
fn print_leftovers(plan: &tidy::Plan) {
    println!("{}", tf!("Task: {}", "任务：{}", plan.request));
    println!("{}", tf!("  record and conversations  {}  (runs: {})", "  记录和会话  {}  （共运行 {} 次）", tidy::size_text(plan.records), plan.attempts));
    for port in &plan.ports {
        for folder in &port.folders {
            let cache = if folder.cache > 0 { tf!(", build cache {}", "，其中构建缓存 {}", tidy::size_text(folder.cache)) } else { String::new() };
            println!("  {}  {}{cache}  {}", folder.part.label(), tidy::size_text(folder.bytes), folder.path.display());
        }
        for other in &port.others {
            println!("{}", tf!("    another task also worked on it: {other}", "    另有任务也做过它：{other}"));
        }
        let problem = port.problem();
        if !problem.is_empty() {
            println!("{}", tf!("    cannot be deleted: {problem}", "    不能删：{problem}"));
        }
    }
}

fn find_run(runs: &[launch::Run], id: &str) -> Result<launch::Run> {
    runs.iter().find(|run| run.id == id).cloned().with_context(|| tf!("no run with id {id}", "没有编号为 {id} 的运行"))
}

/// 一轮的总结和下一轮的建议。
fn print_review(run: &launch::Run, retro: &retro::Retro, dir: &Path) {
    println!("{}", tf!("{} after {} ({})", "{}，用了 {}（{}）", retro::ending(run), run.elapsed_text(), run.config.request));
    println!("{}", retro.summary);
    let list = |title: &str, items: &[String]| {
        if !items.is_empty() {
            println!("\n{title}");
            items.iter().for_each(|item| println!("  - {item}"));
        }
    };
    list(t!("Learned", "经验"), &retro.lessons);
    println!("\n{}", tf!("Next round: {}", "下一轮：{}", retro.direction.label()));
    println!("  {}", retro.why);
    println!("\n{}\n  {}", t!("Suggested request", "建议的任务"), retro.prompt);
    list(t!("Left for later rounds", "留给后面几轮"), &retro.later);
    println!("\n{}", tf!(
        "Written by {} from the log; it does not count toward any verdict. To start the next round with this request (add --request to change it, and the options you used before):\n  veriport -C {} launch --after {} --model {} --permission-mode {}",
        "由 {} 根据记录写成，不影响任何结论。用这个任务开始下一轮（想改任务就加 --request，其他选项照上次的加）：\n  veriport -C {} launch --after {} --model {} --permission-mode {}",
        retro.model, dir.display(), run.id, run.config.model, run.config.permission_mode
    ));
}

fn print_run(run: &launch::Run, project: Option<&PathBuf>, round: usize) {
    let state = run.state();
    let elapsed = run.elapsed_text();
    let model = if run.config.model.is_empty() { t!("default model", "默认模型") } else { &run.config.model };
    let agent = if run.config.agent == "pi" { "pi" } else { "Claude Code" };
    println!("{}  {}  {}  {}  {}  {}", run.id, state.label(), elapsed, agent, model, run.config.request);
    if let Some(brief) = run.brief() {
        if let Some(report) = brief.reports.last() {
            println!("{}", tf!("    progress at {}: {}", "    {} 的进展：{}", report.at, report.text));
        }
        if !brief.problem.is_empty() {
            println!("{}", tf!("    the last progress report failed: {}", "    最近一次进度汇报没有做成：{}", brief.problem));
        }
    }
    if round > 1 {
        println!("{}", tf!("    round {round}, continues {}", "    第 {round} 轮，接着 {}", run.config.after));
    }
    if let Some(retro) = retro::Retro::of(run).filter(retro::Retro::ready) {
        println!("{}", tf!("    next round ({}): {}", "    下一轮（{}）：{}", retro.direction.label(), retro.prompt));
        println!("{}", tf!("    whole review: veriport runs review {}", "    完整的总结：veriport runs review {}", run.id));
    }
    let progress = run.progress();
    for line in &progress.recent {
        println!("    {line}");
    }
    if let Some(result) = &progress.result {
        println!("    {result}");
    }
    if state != launch::State::Running && state != launch::State::Finished && !progress.errors.is_empty() {
        println!("    {}", progress.errors.replace('\n', "\n    "));
    }
    if let Some(project) = project {
        println!("{}", tf!("    project: {}", "    项目：{}", project.display()));
    }
}

#[derive(Subcommand)]
enum WorthCommand {
    /// Record the facts found (run by the profiler). The tool derives the conclusion: only low efficiency or no maintenance makes it worth rewriting
    Set {
        /// Maintenance: active (maintained) | stale (rarely updated) | abandoned (unmaintained)
        #[arg(long)]
        maintenance: String,
        /// Evidence: date of the latest release or commit, whether issues get answered, whether it still builds
        #[arg(long)]
        maintenance_evidence: String,
        /// Efficiency: low | adequate (good enough) | high (already high)
        #[arg(long)]
        efficiency: String,
        /// Evidence: language and implementation approach, measured time, or public benchmarks
        #[arg(long)]
        efficiency_evidence: String,
        /// An existing implementation that is maintained, faster and consistent with the reference software's output (repeatable). If there is one, writing another is not recommended
        #[arg(long)]
        alternative: Vec<String>,
        #[arg(long, default_value = "")]
        note: String,
    },
}

fn print_worth(project: &Project) -> Result<Gate> {
    let gate = worth::gate(project)?;
    match worth::load(project)? {
        None => println!("{}", t!("Value of rewriting: not yet assessed (the profiler runs veriport worth set)", "重写的价值：还没有评估（画像 Agent 运行 veriport worth set）")),
        Some(worth) => {
            println!("{}", tf!("Value of rewriting: {} ({})", "重写的价值：{}。{}", worth.value().label(), worth.because()));
            println!("{}", tf!("  maintenance  {}: {}", "  维护  {}：{}", worth.maintenance.label(), worth.maintenance_evidence));
            println!("{}", tf!("  efficiency   {}: {}", "  效率  {}：{}", worth.efficiency.label(), worth.efficiency_evidence));
            for alternative in &worth.alternatives {
                println!("{}", tf!("  faster existing implementation  {alternative}", "  现成的更快实现  {alternative}"));
            }
            if !worth.note.is_empty() {
                println!("{}", tf!("  note  {}", "  备注  {}", worth.note));
            }
            println!("{}", tf!("Gate: {}", "关口：{}", gate.label()));
            if matches!(gate, Gate::Hold) {
                println!("{}", worth::how_to_decide());
            }
        }
    }
    Ok(gate)
}

fn print_relaxed(relaxed: &[veriport_core::relaxed::Relaxed]) {
    if !relaxed.is_empty() {
        println!("{}", t!("Looser than the default in the contract:", "契约里比默认宽松的设置："));
        for relaxed in relaxed {
            println!("  - {}", relaxed.text());
        }
    }
}

fn print_summary(summary: &Summary) {
    println!("{} → {}", summary.reference, summary.target);
    println!("{}", tf!("Verdict: {}", "结论：{}", summary.verdict.label()));
    println!("{}",summary.science_text());
    print_relaxed(&summary.relaxed);
    println!();
    if let Some(worth) = &summary.worth {
        println!("{}", tf!("Value of rewriting                {}: {}; {}", "重写的价值      {}：{}；{}", worth.value().label(), worth.because(), summary.gate.label()));
    }
    println!("{}", tf!("Holdout concordance               {}", "留出数据一致率  {}", summary.concordance_text()));
    println!("{}", tf!("Open bugs                         {}", "未解决的 bug    {}", summary.open_bugs));
    println!("{}", tf!("Untriaged differences             {}", "未分类的差异    {}", summary.untriaged));
    println!("{}", tf!("Option coverage                   {}", "参数覆盖        {}", summary.coverage_text()));
    println!("{}", tf!("Time / memory                     {} / {}", "用时 / 内存     {} / {}", summary.time_text(), summary.memory_text()));
    println!("{}", tf!("Cross-check                       {}", "交叉检验        {}", summary.crosscheck_text()));
    println!("{}", tf!(
        "List thickness                    {}{}",
        "清单厚度        {}{}",
        summary.thickness.brief(),
        match summary.thickness.escaped() {
            0 => String::new(),
            escaped => tf!("; differences found only outside the acceptance list: {escaped}", "；清单之外才发现的差异 {escaped} 条"),
        }
    ));
    match &summary.bench {
        Some(evidence) => println!("{}", tf!(
            "Performance evidence              {} benchmarks{}; {} advice items pending decision",
            "性能证据        {} 条基准{}；建议 {} 条待决定",
            evidence.benches.len(),
            if evidence.stale() { t!(", some from older code", "，部分是旧代码的结果") } else { "" },
            summary.advice.iter().filter(|advice| advice.open()).count()
        )),
        None => println!("{}", t!("Performance evidence              no benchmark records yet (veriport bench)", "性能证据        还没有基准记录（veriport bench）")),
    }
    println!("{}", tf!("Reference software issues         {}", "参考软件的问题  {}", summary.reference_issues_text()));
    let waiting = summary.awaiting_ruling();
    if !waiting.is_empty() || summary.pending_decisions > 0 {
        let ids: Vec<&str> = waiting.iter().map(|finding| finding.id.as_str()).collect();
        println!("{}", tf!(
            "Awaiting the researcher's ruling  {} findings{}; {} pending decisions (veriport decide)",
            "等研究者裁决    发现 {} 条{}；待裁决事项 {} 条（veriport decide）",
            waiting.len(),
            if ids.is_empty() { String::new() } else { tf!(" ({})", "（{}）", ids.join(t!(", ", "、"))) },
            summary.pending_decisions
        ));
    }
    println!();
    match &summary.evaluation {
        None => println!("{}", t!("Five-layer validation  no evaluation results yet", "五层验证  还没有评估结果")),
        Some(evaluation) => {
            println!("{}", tf!("Five-layer validation  {}{}", "五层验证  {}{}", evaluation.kind(), if evaluation.stale { t!(" (stale)", "（已过期）") } else { "" }));
            for layer in Layer::REQUIRED {
                let (passed, total) = evaluation.outcome.tally(layer);
                println!("{}", tf!("  {:<13} {passed} / {total}", "  {:<10} {passed} / {total}", layer.label()));
            }
        }
    }
    println!();
    println!("{}", tf!("Milestones {} / {}", "里程碑 {} / {}", summary.milestones_passed, summary.milestones.len()));
    // 中文占两格，按显示宽度对齐。
    let cells = |text: &str| text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum::<usize>();
    let widest = summary.milestones.iter().map(|row| cells(row.label())).max().unwrap_or(0);
    for row in &summary.milestones {
        let label = row.label();
        println!("  {:<6} {label}{}  {}", row.milestone.id, " ".repeat(widest - cells(label)), row.milestone.title);
    }
    println!();
    println!("{}", t!("Findings", "发现记录"));
    for class in Class::ALL {
        println!("{}", tf!(
            "  {:<22} {} ({} open)",
            "  {:<16} {} 条（未解决 {}）",
            class.label(),
            summary.in_class(class).len(),
            summary.open_in_class(class)
        ));
    }
    if !summary.blockers.is_empty() {
        println!();
        println!("{}", t!("Reasons the contract is not met", "未达标的原因"));
        for blocker in &summary.blockers {
            println!("  - {blocker}");
        }
    }
}

fn print_judged(project: &Project, outcome: &EvalOutcome) -> Result<()> {
    print_outcome(outcome, &accepted::load(project)?.judge(outcome));
    Ok(())
}

fn print_outcome(outcome: &EvalOutcome, judged: &Judged) {
    println!("{}",veriport_core::science::summary(&outcome.results));
    for result in &outcome.results {
        if let Some(e) = &result.science {
            if !e.reference_passed || !result.passed {
                println!("  {} · {} · {} · {}",result.case,result.name,result.detail,e.source);
            }
        }
    }
    for layer in Layer::REQUIRED {
        let (passed, total) = outcome.tally(layer);
        println!("{}", tf!("  {:<13} {passed} / {total}", "  {:<10} {passed} / {total}", layer.label()));
    }
    if outcome.holdout_skipped > 0 {
        println!("{}", tf!("  {} holdout cases were not run: there is no holdout data here", "  有 {} 个留出用例没有运行：这里没有留出数据", outcome.holdout_skipped));
    }
    if outcome.not_due > 0 {
        println!("{}", tf!("  {} cases were not run: their milestones are not part of this code yet", "  有 {} 个用例没有运行：它们的里程碑还不在这份代码里", outcome.not_due));
    }
    if !judged.accepted.is_empty() {
        println!();
        println!("{}", t!("Did not pass, accepted by the researcher (not counted as failures)", "没有通过、研究者已接受的检查（不算失败）"));
    }
    for item in &judged.accepted {
        println!("  ~ {} · {} · {} ({}, {})", item.result.case, item.result.layer.label(), item.result.name, item.waiver.finding, item.waiver.ruling.by);
    }
    if !judged.failed.is_empty() {
        println!();
        println!("{}", t!("Failed checks", "未通过的检查"));
    }
    for result in &judged.failed {
        let place = if result.case.is_empty() { String::new() } else { format!("{} · ", result.case) };
        println!("  ✗ {place}{} · {}", result.layer.label(), result.name);
        if result.total > 0 {
            println!("{}", tf!("      matched {} / {}", "      一致 {} / {}", result.matched, result.total));
        }
        if !result.stage.is_empty() {
            println!("{}", tf!("      first diverging stage: {}", "      首个分歧阶段：{}", result.stage));
        }
        if !result.detail.is_empty() {
            println!("      {}", result.detail);
        }
    }
}

/// 保存证明，把未通过的检查记成发现，打印结果。有检查未通过时返回状态码 1。
fn record(project: &Project, attestation: &Attestation, trust: Trust) -> Result<ExitCode> {
    let body = attestation.body()?;
    let path = attest::save(project, attestation)?;
    // 分支上的检查由做这个里程碑的 Agent 自己改到通过，不建发现；合并时才对账。
    let sync = if branches::mark(&project.root).is_some() { Default::default() } else { findings::sync_from_eval(project, &body.outcome)? };

    if let Err(error) = effort::observe(project, &body.outcome) {
        eprintln!("{}", tf!("note: progress could not be recorded ({error:#})", "提示：没能记下有没有进展（{error:#}）"));
    }

    let judged = accepted::load(project)?.judge(&body.outcome);
    let mut broken = history::broken_by(project, &judged.failed, &sync.created);
    let brief = EvalBrief::from_attestation(attestation, trust)?;
    let (passed, total) = brief.totals();
    let (kind, what) = if body.environment.submitted { ("submit", t!("Independent evaluation", "独立评估")) } else { ("eval", t!("Local evaluation", "本地评估")) };
    let title = if !brief.build_ok {
        tf!("{what}: build failed", "{what}：构建失败")
    } else if brief.failed.is_empty() {
        tf!("{what}: all checks passed ({passed} / {total})", "{what}：{passed} / {total} 项检查全部通过")
    } else if judged.failed.is_empty() {
        tf!("{what}: {passed} / {total} checks passed, the researcher accepted the other {}", "{what}：{passed} / {total} 项检查通过，其余 {} 项是研究者接受的差异", judged.accepted.len())
    } else {
        tf!("{what}: {} checks failed ({passed} / {total} passed)", "{what}：{} 项检查未通过（通过 {passed} / {total}）", judged.failed.len())
    };
    let mut notes = vec![tf!("evaluator {}, sandbox {}", "评估方 {}，沙箱 {}", body.environment.host, body.environment.sandbox)];
    if trust != Trust::Independent && body.environment.submitted {
        notes.push(t!("the signing public key is not trusted, so this is not an independent evaluation", "签名的公钥不受信任，不算独立评估").to_string());
    }
    if body.outcome.holdout_skipped > 0 {
        notes.push(tf!("{} holdout cases were not run", "{} 个留出用例没有运行", body.outcome.holdout_skipped));
    }
    if !sync.created.is_empty() {
        notes.push(tf!("new findings: {}", "新建发现 {}", sync.created.join(t!(", ", "、"))));
    }
    let (moment, tally) = (if kind == "submit" { Moment::Submit } else { Moment::Eval }, snapshots::Tally::from(&brief));
    // Keep the attestation and pass/fail counts independent of advice.
    let later = branches::not_due(project);
    let mut signals = veriport_core::oversight::checks_to_signals(
        body.outcome.build_ok, judged.failed.iter().filter(|f| !later.contains(&f.milestone)),
    );
    match veriport_core::oversight::scan(project) {
        Ok(scan) => signals.extend(scan.signals),
        Err(err) => eprintln!("{} {err:#}", t!("Source inspection incomplete.", "源码检查未完成。")),
    }
    // Show the highest-priority risk last, at the top of the timeline.
    use veriport_core::oversight::Action;
    signals.sort_by_key(|s| match s.action {
        Action::Pause => 0, Action::Research => 1, Action::Repair => 2,
    });
    for signal in signals.iter().take(12).rev() {
        veriport_core::oversight::record(project, signal);
        if signal.action == Action::Pause {
            eprintln!("{}", signal.describe());
        }
    }
    events::record_as(project, &events::current_actor(project), kind, title, notes.join(t!("; ", "；")), Some(brief));
    let snapshot = snapshots::record(project, moment, "", Some(tally));
    print_outcome(&body.outcome, &judged);
    let early = judged.failed.iter().filter(|result| later.contains(&result.milestone)).count();
    if early > 0 {
        println!("{}", tf!("  {early} of them belong to milestones that are not merged yet: no findings are created for those", "  其中 {early} 项属于还没有合并的里程碑：不为它们建发现"));
    }
    println!();
    println!("{}", tf!("Attestation: {}", "评估证明：{}", path.strip_prefix(&project.root).unwrap_or(&path).display()));
    if let Some(id) = snapshot {
        println!("{}", tf!("Snapshot: {}", "快照：{}", snapshots::short(&id)));
        // 刚坏的那几项：不通过的那一份就是刚存下的这份。
        for regression in broken.iter_mut().filter(|one| one.bad.is_none()) {
            regression.bad = Some(id.clone());
        }
    }
    history::print_regressions(&broken);
    if !sync.created.is_empty() {
        println!("{}", tf!("New findings (untriaged): {}", "新建发现记录（未分类）：{}", sync.created.join(t!(", ", "、"))));
    }
    if !sync.now_passing.is_empty() {
        println!("{}", tf!("Findings whose check now passes, to be closed after verification: {}", "对应的检查已通过、等待核实后关闭的发现：{}", sync.now_passing.join(t!(", ", "、"))));
    }
    let inherited = judged.failed.iter().filter(|result| result.inherited()).count();
    if inherited > 0 {
        println!("{}", tf!(
            "{inherited} scientific checks failed because the port reproduces an error of the reference software. This is not a mistake in the port: do not change the code for it, the researcher decides",
            "有 {inherited} 项科学检验没有通过，是因为照原样复现了参考软件的错误。这不是移植写错了：不要为它改代码，由研究者决定"
        ));
    }
    let ok = body.outcome.build_ok && judged.failed.len() == inherited;
    Ok(if ok { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

fn submit(project: &Project, ssh: Option<String>, remote: Option<String>) -> Result<ExitCode> {
    let config = attest::evaluator_config(project)?;
    veriport_core::proof::validate_config(&config)?;
    let route = veriport_core::environment::route(&project.root)?;
    let restricted = veriport_core::proof::strict(&config) || route.evaluator.is_some();
    if restricted && (ssh.as_ref().is_some_and(|s|s!=&config.ssh) || remote.as_ref().is_some_and(|r|r!=&config.remote)) {
        bail!("the evaluator is bound to the approved contract");
    }
    let ssh = ssh.unwrap_or(config.ssh.clone());
    let name = project.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let remote = remote.unwrap_or(config.remote.clone()).replace("{project}", &name);
    if remote.trim().is_empty() {
        bail!("{}", t!("no independent evaluation environment is configured: set remote (and ssh and public_keys) in veriport/evaluator.yaml", "还没有配置独立评估环境：在 veriport/evaluator.yaml 里填写 remote（以及 ssh 和 public_keys）"));
    }
    let check = lock::check(project)?;
    if check.approved.is_none() || !check.intact() {
        let changed: Vec<&str> = check.modified.iter().chain(&check.missing).map(String::as_str).collect();
        events::record(project, "rejected", t!("Submission blocked: locked files were changed", "提交被拦下：已锁定的文件被改动"), changed.join(t!(", ", "、")));
        bail!("{}", t!("the contract is not approved or locked files were changed, so nothing can be submitted for evaluation (run veriport check to see)", "契约未批准或已锁定的文件被改动，不能提交评估（运行 veriport check 查看）"));
    }
    if !check.unsealed.is_empty() {
        bail!("{}", tf!("{} acceptance files are not sealed yet; run veriport seal first", "有 {} 个验收文件尚未封存，先运行 veriport seal", check.unsealed.len()));
    }
    let sources = checks::load(&project.root)?.candidate.sources;
    let local_hash = attest::candidate_hash(&project.root, &sources)?;
    let submission = attest::pack_submission(project, &sources)?;
    if restricted {
        let signed=veriport_core::proof::submit(project,submission)?;
        if signed.body()?.candidate!=local_hash {bail!("the evaluated code changed during submission");}
        println!("{}",t!("Verified restricted evaluator, signature and complete snapshot", "已核对受限验收服务、签名和完整快照"));
        return record(project,&signed,Trust::Independent);
    }

    let mut command = if ssh.trim().is_empty() {
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command.args(["evaluate", "--evidence", &remote]);
        // 评估方在自己的目录里运行，不继承提交方的当前目录。
        command.current_dir(std::env::temp_dir());
        println!("{}", tf!("Submitting to the independent evaluation directory on this machine {remote} ({} KB)…", "提交给本机的独立评估目录 {remote}（{} KB）…", submission.len() / 1024));
        command
    } else {
        let mut command = veriport_core::transport::ssh(&ssh)?;
        let quoted = format!("'{}'", remote.replace('\'', "'\\''"));
        command.args(["-oClearAllForwardings=yes", "--", &ssh, "veriport", "evaluate", "--evidence", &quoted]);
        println!("{}", tf!("Submitting to the evaluation server {ssh}:{remote} ({} KB)…", "提交给评估服务器 {ssh}:{remote}（{} KB）…", submission.len() / 1024));
        command
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context(t!("cannot start the evaluator", "无法启动评估方"))?;
    let mut stdin = child.stdin.take().context(t!("cannot connect to the evaluator's input", "无法连接评估方的输入"))?;
    let writer = std::thread::spawn(move || stdin.write_all(&submission));
    let output = child.wait_with_output()?;
    let _ = writer.join();
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr).trim().to_string();
        events::record(project, "rejected", t!("Submission rejected by the evaluator", "提交被评估方拒绝"), reason.as_str());
        bail!("{}", tf!("the evaluator refused or failed: {reason}", "评估方拒绝或失败：{reason}"));
    }
    let attestation: Attestation =
        serde_json::from_slice(&output.stdout).context(t!("the evaluator did not return an attestation", "评估方返回的不是评估证明"))?;
    let trust = attestation.trust(&config.public_keys)?;
    let body = attestation.body()?;
    if body.candidate != local_hash || local_hash != attest::candidate_hash(&project.root,&sources)? {
        bail!("{}", t!("the evaluator evaluated code that differs from the local code (the fingerprints differ); the attestation is void", "评估方评估的代码与本地不一致（指纹不同），证明作废"));
    }
    if body.contract != attest::contract_hash(project)? {
        bail!("{}", t!("the evaluator used a contract that differs from this project's; the attestation is void", "评估方依据的契约与本项目不同，证明作废"));
    }
    match trust {
        Trust::Independent => println!("{}", tf!("Signature valid, evaluator: {} ({})", "签名有效，评估方：{}（{}）", body.environment.host, body.environment.sandbox)),
        Trust::Local => println!("{}", tf!(
            "Note: the signing public key {} is not in the trusted list in veriport/evaluator.yaml; this result is not an independent evaluation",
            "注意：签名的公钥 {} 不在 veriport/evaluator.yaml 的受信任列表里，这份结果不算独立评估",
            attestation.public_key
        )),
    }
    record(project, &attestation, trust)
}

fn key_path(key: Option<PathBuf>) -> PathBuf {
    key.unwrap_or_else(attest::default_key_path)
}

/// 不需要当前目录是项目的命令。
fn standalone(command: &Command, dir: &Path) -> Option<Result<ExitCode>> {
    Some(match command {
        // Read-only inspections precede actor attribution, role checks and writer leases.
        Command::Audit { from, json } => (|| {
            let project = Project::discover(dir)?;
            let source = from.as_ref().map(|path| dir.join(path));
            let result = veriport_core::audit::inspect(&project, source.as_deref());
            println!("{}", if *json { serde_json::to_string_pretty(&result)? } else { result.summary() });
            Ok(if result.blockers.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        })(),
        Command::BackupEvidence { to } => (|| {
            let result = veriport_core::backup::export(&Project::discover(dir)?, &dir.join(to))?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Recover { git: true, apply: false, .. } => (|| {
            println!("{}", snapshots::recover_git(&Project::discover(dir)?, false)?);
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Recover { apply: false, milestone, from, .. } => (|| {
            let project = Project::discover(dir)?;
            let source = from.as_ref().map(|path| dir.join(path));
            let plan = veriport_core::evidence::recover(&project, milestone.as_deref(), source.as_deref(), false)?;
            println!("{}", serde_json::to_string_pretty(&plan)?);
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Env { action } => environment::run(dir, action),
        Command::Hosted { action } => hosted::run(dir, action),
        Command::Worker => veriport_core::transport::serve().map(|_| ExitCode::SUCCESS),
        Command::WorkerProcess { kind, id } => veriport_core::jobs::process(kind,id).map(|_| ExitCode::SUCCESS),
        Command::Doctor { gateway } => {
            let detection = launch::detect(gateway);
            print_detection(&detection);
            // 两种 Agent 有一种能用就能启动；默认用 pi。
            let usable: Vec<&str> = launch::AGENTS.into_iter().filter(|agent| detection.problems(agent, false).is_empty()).collect();
            match usable.first() {
                Some(&"pi") => println!("{}", t!("Runs use pi by default; --agent claude uses Claude Code.", "运行默认用 pi；--agent claude 改用 Claude Code。")),
                Some(_) => println!("{}", t!("pi is not usable here: start runs with --agent claude.", "这里用不了 pi：启动时加 --agent claude。")),
                None => {}
            }
            let ready = !usable.is_empty();
            Ok(if ready { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Command::Web { port, no_open } => open_web(dir, *port, !no_open),
        Command::TtyHost => (|| {
            let job = std::env::var(veriport_core::tty::JOB_ENV).context("tty-host is started by the desktop app")?;
            // 单线程托管程序在启动任何 I/O 线程前移除任务，避免传给 Claude 及其子进程。
            #[cfg(windows)]
            std::env::remove_var(veriport_core::tty::JOB_ENV);
            let code = veriport_core::tty::host(&serde_json::from_str(&job)?)?;
            Ok(ExitCode::from(code.clamp(0, 255) as u8))
        })(),
        Command::Drive => (|| {
            let job = std::env::var(veriport_core::drive::JOB_ENV).context("drive is started by veriport launch")?;
            let code = veriport_core::drive::run(serde_json::from_str(&job)?)?;
            Ok(ExitCode::from(code.clamp(0, 255) as u8))
        })(),
        Command::Narrate => (|| {
            let job = std::env::var(veriport_core::narrate::JOB_ENV).context("narrate is started by veriport launch")?;
            veriport_core::narrate::run(serde_json::from_str(&job)?)?;
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Launch { request, after, agent, model, subagent_model, role_models, summary_model, thinking, context, max_output, gateway, own_login, permission_mode, max_hours, role_minutes, confirm_contract, parallel } => (|| {
            let after = after.clone().unwrap_or_default();
            let request = match request {
                Some(request) => request.clone(),
                None => {
                    let previous = find_run(&launch::list(dir), &after)?;
                    retro::Retro::of(&previous).filter(retro::Retro::ready).map(|retro| retro.prompt).with_context(|| tf!("{after} has no review yet: run veriport runs review {after}, or give --request", "{after} 还没有总结：先运行 veriport runs review {after}，或者用 --request 写明任务"))?
                }
            };
            let mut config = launch::Config {
                agent: agent.clone(),
                request,
                after,
                model: model.clone(),
                subagent_model: subagent_model.clone(),
                role_models: role_models.iter().cloned().collect(),
                summary_model: summary_model.clone(),
                tuning: Default::default(),
                gateway: if *own_login { String::new() } else { gateway.clone() },
                permission_mode: permission_mode.clone(),
                max_hours: *max_hours,
                role_minutes: *role_minutes,
                terminal: false,
                confirm_contract: *confirm_contract,
                parallel: *parallel,
            };
            tune(&mut config, [("thinking", thinking), ("context", context), ("output", max_output)])?;
            let detection = launch::detect(gateway);
            let run = launch::start(dir, &config, &detection)?;
            println!("{}", tf!("Started {} (process {}), running in the background", "已启动 {}（进程 {}），在后台运行", run.id, run.pid));
            for model in config.models_used().into_iter().filter(|_| config.tunable()) {
                println!("{model}: {}", config.effective(&detection, model).text());
            }
            if !config.after.is_empty() {
                println!("{}", tf!("Round {}: {}", "第 {} 轮：{}", retro::round(&launch::list(dir), &run), config.request));
            }
            println!("{}", tf!("Step-by-step log: {}", "逐条记录：{}", run.log.display()));
            println!("{}", tf!("View: veriport -C {} runs  Stop: veriport -C {} runs stop {}", "查看：veriport -C {} runs　停止：veriport -C {} runs stop {}", dir.display(), dir.display(), run.id));
            if config.permission_mode == "bypassPermissions" {
                println!("{}", t!("Note: in this run the model can run any command without confirmation.", "注意：这次运行里模型可以不经确认运行任何命令。"));
            } else {
                if config.agent == "pi" {
                    println!("{}", t!("This is a trial run: only veriport's own commands are executed, so the workflow stops early. For a real run add --permission-mode bypassPermissions.", "这是试运行：只执行 veriport 自己的命令，流程会早早停下。正式运行请加 --permission-mode bypassPermissions。"));
                } else {
                    println!("{}", t!("This is a trial run: commands are not executed and the workflow stops at the first step. For a real run add --permission-mode bypassPermissions.", "这是试运行：命令不会被执行，流程会停在第一步。正式运行加 --permission-mode bypassPermissions。"));
                }
            }
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Runs { command } => (|| {
            let runs = launch::list(dir);
            match command {
                None if runs.is_empty() => println!("{}", t!("No runs have been started from this directory yet (veriport launch)", "这个目录下还没有启动过运行（veriport launch）")),
                None => {
                    let projects = owners::projects_of_runs(dir);
                    runs.iter().for_each(|run| print_run(run, projects.get(&run.id), retro::round(&runs, run)));
                }
                Some(RunsCommand::Stop { id }) => {
                    let Some(run) = runs.iter().find(|run| &run.id == id) else {
                        bail!("{}", tf!("no run with id {id}", "没有编号为 {id} 的运行"));
                    };
                    run.stop()?;
                    println!("{}", tf!("Stopped {id}", "已停止 {id}"));
                }
                Some(RunsCommand::Say { id, text }) => {
                    let Some(run) = runs.iter().find(|run| &run.id == id) else {
                        bail!("{}", tf!("no run with id {id}", "没有编号为 {id} 的运行"));
                    };
                    run.tell(text)?;
                    println!("{}", t!("Sent. The supervisor reads it after its current step.", "已发送。监督者做完当前这一步后会看到。"));
                }
                Some(RunsCommand::Review { id, again }) => {
                    let run = find_run(&runs, id)?;
                    let retro = match retro::Retro::of(&run).filter(|retro| retro.ready() && !again) {
                        Some(retro) => retro,
                        None => {
                            println!("{}", tf!("Asking {} once; this can take a few minutes…", "正在问一次 {}，可能要几分钟…", run.config.model));
                            retro::write(&run)?
                        }
                    };
                    print_review(&run, &retro, dir);
                }
                Some(RunsCommand::Delete { id, dry_run: true, .. }) => print_leftovers(&tidy::plan(dir, id)?),
                Some(RunsCommand::Delete { id, projects, .. }) => {
                    let projects: Vec<PathBuf> = projects.iter().map(|project| dir.join(project)).collect();
                    let left = tidy::plan(dir, id)?.ports.into_iter().map(|port| port.root).filter(|root| !projects.iter().any(|project| project.canonicalize().is_ok_and(|project| project == *root)));
                    let left: Vec<PathBuf> = left.collect();
                    let moved = tidy::delete(dir, id, &projects)?;
                    println!("{}", tf!("Moved to the trash ({})", "已移到废纸篓（{}）", tidy::size_text(moved)));
                    for root in left {
                        println!("{}", tf!("Kept the project {}", "项目还留着：{}", root.display()));
                    }
                }
                Some(RunsCommand::Clean { id }) => {
                    let freed = tidy::clean(dir, id)?;
                    println!("{}", tf!("Build cache deleted, {} freed", "已清掉构建缓存，腾出 {}", tidy::size_text(freed)));
                }
            }
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Init { request, report_lang } => (|| {
            let report_lang = match report_lang.as_str() {
                "auto" | "" => Lang::of_text(request),
                other => parse_lang(other)?,
            };
            std::fs::create_dir_all(dir).with_context(|| tf!("cannot create directory {}", "无法创建目录 {}", dir.display()))?;
            let fresh = !dir.join(veriport_core::project::GUARD).try_exists()?;
            let check_git = fresh && snapshots::find_git().is_some();
            if check_git {
                snapshots::check_worktrees(&dir.canonicalize()?)?;
            }
            let created = template::init(dir, request)?;
            if let (false, Ok(project)) = (created.is_empty(), Project::discover(dir)) {
                project.set_report_lang(report_lang)?;
                events::record(&project, "init", t!("Project created", "建立项目"), request.as_str());
                let own = project.root.join(".git").exists();
                if check_git && !own {
                    snapshots::snapshot(&project, Moment::Init, request, None)?;
                } else {
                    snapshots::record(&project, Moment::Init, request, None);
                }
                if let Some(outer) = snapshots::surrounding(&project.root).filter(|_| !own) {
                    println!("{}", tf!("The project is inside the git repository {}. It keeps its history in its own repository; nothing is committed to the outer one", "项目在 git 仓库 {} 里面。它的历史存在自己的仓库里，不会往外层仓库提交任何东西", outer.display()));
                }
            }
            println!("{}", tf!("Created {1} files in {0}", "已在 {} 新建 {} 个文件", dir.display(), created.len()));
            println!("{}", t!("Next: fill in veriport/profile.md and veriport/contract.yaml, then run veriport approve", "下一步：填写 veriport/profile.md 和 veriport/contract.yaml，然后运行 veriport approve"));
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Evaluate { evidence, key, sandbox } => (|| {
            let mut submission = Vec::new();
            std::io::stdin().read_to_end(&mut submission).context(t!("cannot read the submission", "无法读取提交内容"))?;
            let attestation = attest::evaluate_submission(evidence, &submission, &key_path(key.clone()), sandbox)?;
            println!("{}", serde_json::to_string(&attestation)?);
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Capture { input, out, expect_exit, once, replayable, command } => (|| {
            // 评估方的目录在第一次提交之前还不是完整的项目，所以这里不要求。
            let root = Project::discover(dir).map(|project| project.root).or_else(|_| std::fs::canonicalize(dir))?;
            // 带空格的参数补上引号，免得拼成一条 shell 命令后被拆开。
            let words: Vec<String> = command
                .iter()
                .map(|word| {
                    if word.chars().any(|c| c.is_whitespace() || c == '\'' || c == '"') && !word.contains('{') {
                        format!("'{}'", word.replace('\'', "'\\''"))
                    } else {
                        word.clone()
                    }
                })
                .collect();
            let record = veriport_core::eval::capture_with_replay(&root, input, out, &words.join(" "), *expect_exit, *once, *replayable)?;
            if let Ok(project) = Project::discover(&root) {
                let cost = tf!(
                    "input {input}; {:.2} s, peak memory {:.1} MB",
                    "输入 {input}；用时 {:.2} 秒，峰值内存 {:.1} MB",
                    record.seconds.unwrap_or(0.0),
                    record.peak_rss_bytes.unwrap_or(0) as f64 / 1048576.0
                );
                events::record(&project, "capture", tf!("Captured reference result {out}", "采集参考结果 {out}"), cost);
            }
            println!("{}", tf!(
                "Reference result saved to {out} ({:.2} s, peak memory {:.1} MB)",
                "参考结果已保存到 {out}（用时 {:.2} 秒，峰值内存 {:.1} MB）",
                record.seconds.unwrap_or(0.0),
                record.peak_rss_bytes.unwrap_or(0) as f64 / 1048576.0
            ));
            if !record.varies.is_empty() {
                println!("{}", tf!(
                    "The reference software ran twice and these files differ between the runs: {}\nThe second version is in {out}/_again. A case that compares them as they are cannot be sealed",
                    "参考软件运行了两次，这些文件两次不一样：{}\n第二次的内容在 {out}/_again。照原样比较它们的用例不能封存",
                    record.varies.join(t!(", ", "、"))
                ));
            }
            println!("{}", t!("Next: prepare the milestone manifest for the supervisor", "下一步请准备里程碑清单，交给主会话封存"));
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Keygen { key } => (|| {
            let path = key_path(key.clone());
            let public = attest::keygen(&path)?;
            println!("{}", tf!("Signing key written to {} (do not copy it to the development machine)", "签名密钥已写入 {}（不要复制到开发机）", path.display()));
            println!("{}", tf!("Public key: {public}", "公钥：{public}"));
            println!("{}", t!("Add the public key to public_keys in veriport/evaluator.yaml on the development machine", "把公钥填进开发机上 veriport/evaluator.yaml 的 public_keys"));
            Ok(ExitCode::SUCCESS)
        })(),
        _ => return None,
    })
}

fn guard_hook() -> ExitCode {
    let mut raw = String::new();
    if std::io::stdin().read_to_string(&mut raw).is_err() {
        return ExitCode::SUCCESS;
    }
    // 输入无法解析时无从判断是否在 veriport 项目内，放行，由哈希锁兜底。
    let Ok(mut input) = serde_json::from_str::<HookInput>(&raw) else {
        return ExitCode::SUCCESS;
    };
    // 回答追问的会话整个就是一个只读角色。Claude Code 的 hook 不说主会话是谁，从环境里认。
    if let Ok(role) = std::env::var("VERIPORT_ROLE") {
        if matches!(role.as_str(), guard::INQUIRER | guard::AUDITOR) {
            input.agent_type = Some(role);
        }
    }
    let mut report = guard::inspect_hook(&input);
    let project = report.root.clone().map(|root| Project { root });
    let arg = |key: &str| input.tool_input.get(key).and_then(|v| v.as_str()).unwrap_or("");
    let delegation = matches!(input.tool_name.as_str(), "Task" | "Agent");
    let after = matches!(input.hook_event_name.as_deref(), Some("PostToolUse" | "PostToolUseFailure"));

    if let (Some(project), Decision::Allow, false) = (&project, &report.decision, after) {
        let refused = if delegation {
            // 判断不了时放行：这一层只是防止原地打转，不该让流程停下。
            effort::on_delegate(project, &guard::role_from_agent_type(Some(arg("subagent_type"))), arg("description")).unwrap_or_else(|error| {
                eprintln!("{}", tf!("note: progress could not be checked ({error:#})", "提示：没能判断有没有进展（{error:#}）"));
                None
            })
            .map(|reason| format!("veriport: {reason}"))
        } else {
            let role = guard::role_from_agent_type(input.agent_type.as_deref());
            input.agent_id.as_deref().filter(|_| launch::ROLES.contains(&role.as_str())).and_then(|call| effort::overdue(&role, call))
        };
        if let Some(reason) = refused {
            report.decision = Decision::Deny(reason);
        }
    }

    if delegation && (after || report.decision == Decision::Allow) && guard::role_from_agent_type(Some(arg("subagent_type"))) == "validator" {
        let raw: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
        let call = raw.get("tool_use_id").and_then(|id| id.as_str()).unwrap_or_default();
        if let Some(project) = &project {
            if let Err(reason) = effort::validation_hook(project, arg("description"), call, after) {
                report.decision = Decision::Deny(format!("veriport: {reason:#}"));
            }
        } else if !after {
            report.decision = Decision::Deny(t!("Specify the project directory in the validator description", "请在验证任务描述里注明项目目录").into());
        }
    }
    if let Some(project) = &project {
        if delegation && (after || report.decision == Decision::Allow) {
            // 监督者把工作交给角色 Agent，以及角色 Agent 返回。
            let role = guard::role_from_agent_type(Some(arg("subagent_type")));
            let (kind, title) = if after {
                ("returned", tf!("{} returned", "{} 返回", actor_label(&role)))
            } else {
                ("delegate", tf!("Delegated to {}", "交给{}", actor_label(&role)))
            };
            events::record_as(project, &report.role, kind, title, arg("description"), None);
            if after && role == guard::AUDITOR {
                let data: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
                let note = if input.hook_event_name.as_deref() == Some("PostToolUseFailure") {
                    ""
                } else {
                    data.pointer("/tool_response/content/0/text").and_then(|s|s.as_str())
                        .or_else(||data.get("auditor_note").and_then(|s|s.as_str())).unwrap_or("")
                };
                lang::with(branches::home(project).report_lang(), || {
                    veriport_core::oversight::record_review(project, note);
                });
            }
        } else if let Decision::Deny(reason) = &report.decision {
            let what = if delegation { actor_label(&guard::role_from_agent_type(Some(arg("subagent_type")))) } else { report.what.clone() };
            events::record_as(project, &report.role, "denied", tf!("Blocked: {what}", "拦下：{what}"), reason.as_str(), None);
        } else if matches!(input.tool_name.as_str(), "Bash" | "PowerShell") && arg("command").to_ascii_lowercase().contains("veriport") {
            // 记下是谁在运行，随后启动的 veriport 命令据此给自己的事件署名。
            events::mark_actor(project, &report.role);
        }
    }
    if after {
        return ExitCode::SUCCESS;
    }
    // 用户给各角色选了模型：主会话调用时临时指定的模型优先级更高，去掉它，选择才算数。
    let role = guard::role_from_agent_type(Some(arg("subagent_type")));
    if delegation && report.decision == Decision::Allow && std::env::var_os(launch::ROLE_MODELS_ENV).is_some() && launch::ROLES.contains(&role.as_str()) {
        let mut updated = input.tool_input.clone();
        if updated.as_object_mut().is_some_and(|fields| fields.remove("model").is_some()) {
            println!("{}", serde_json::json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "allow", "updatedInput": updated}}));
        }
        return ExitCode::SUCCESS;
    }
    match report.decision {
        Decision::Allow => ExitCode::SUCCESS,
        Decision::Deny(reason) => {
            eprintln!("{reason}");
            ExitCode::from(2)
        }
    }
}

/// 命令行上对模型的调整：`<模型>=<值>` 只改这个模型，单写一个值改这次用到的所有模型；前者优先。
fn tune(config: &mut launch::Config, settings: [(&str, &Vec<String>); 3]) -> Result<()> {
    if !config.tunable() && settings.iter().any(|(_, values)| !values.is_empty()) {
        bail!("{}", t!("--thinking, --context and --max-output apply only to pi running through the gateway", "--thinking、--context 和 --max-output 只对经网关运行的 pi 有效"));
    }
    let used: Vec<String> = config.models_used().into_iter().map(str::to_string).collect();
    for (key, values) in settings {
        for value in values.iter().filter(|value| !value.contains('=')) {
            for model in &used {
                config.tune(model, key, value)?;
            }
        }
        for (model, value) in values.iter().filter_map(|value| value.rsplit_once('=')) {
            if !used.iter().any(|own| own == model) {
                bail!("{}", tf!("this run does not use the model {model}; it uses {}", "这次运行没有用到模型 {model}；用到的有 {}", used.join(", ")));
            }
            config.tune(model, key, value)?;
        }
    }
    Ok(())
}

fn positive(text: &str) -> Result<usize, String> {
    text.parse().ok().filter(|count| *count > 0).ok_or_else(|| t!("give a whole number from 1 up", "请写一个不小于 1 的整数").to_string())
}

fn role_model(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((role, model)) if launch::ROLES.contains(&role) && !model.is_empty() => Ok((role.to_string(), model.to_string())),
        _ => Err(tf!("write it as role=model; the roles are {}", "写成 角色=模型；角色有 {}", launch::ROLES.join(", "))),
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    if let Some(result) = standalone(&cli.command, &cli.dir) {
        return result;
    }

    let mut project = Project::discover(&cli.dir)?;
    veriport_core::environment::require_scheduler(&project.root)?;
    // 和 `git -C`、`make -C` 一样：命令里的相对路径从 -C 给的目录算起。Agent 常从工作目录用
    // `veriport -C <项目> shadow ../<项目>-shadow`，按进程的当前目录算会落到工作目录之外。
    let beside = |path: PathBuf| -> PathBuf {
        if path.is_absolute() {
            return path;
        }
        let mut out = PathBuf::new();
        for part in cli.dir.join(path).components() {
            match part {
                std::path::Component::ParentDir if matches!(out.components().next_back(), Some(std::path::Component::Normal(_))) => {
                    out.pop();
                }
                std::path::Component::CurDir => {}
                other => out.push(other),
            }
        }
        if out.as_os_str().is_empty() { PathBuf::from(".") } else { out }
    };
    // 先认领 hook 留下的角色记号，免得它被后面的命令误用。
    if !matches!(cli.command, Command::Supervise { .. }) {
        events::current_actor(&project);
    }
    if let Some(mark) = branches::mark(&project.root) {
        match &cli.command {
            Command::Raise {question,milestone,options,related,kind}=>{
                if milestone.as_ref().is_some_and(|m|*m!=mark.milestone){bail!("wrong milestone for branch")}
                kind.record(&branches::home(&project),Some(&mark.milestone),question,options,related)?;
                return Ok(ExitCode::SUCCESS);
            }
            // 记录只有一份，在主项目里；从分支里写也写到那里。
            Command::Branch { .. } | Command::Issue { .. } | Command::Advice { .. } | Command::Finding { .. } | Command::Log { .. } => project = branches::home(&project),
            Command::Build(_) | Command::Test(_) | Command::Jobs { .. }
            | Command::Eval { .. } | Command::Check | Command::Status | Command::Supervise { .. } | Command::Bench { .. } | Command::History { .. } | Command::Thickness { .. } => {}
            _ => bail!(
                "{}",
                tf!(
                    "this is the branch of milestone {}; run this command on the project itself: veriport -C {}",
                    "这里是里程碑 {} 的分支；请对项目本身运行这条命令：veriport -C {}",
                    mark.milestone,
                    mark.of
                )
            ),
        }
    }
    match cli.command {
        Command::Init { .. }
        | Command::Audit { .. } | Command::BackupEvidence { .. }
        | Command::Env { .. } | Command::Hosted{..} | Command::Worker | Command::WorkerProcess { .. }
        | Command::Doctor { .. }
        | Command::Launch { .. }
        | Command::TtyHost
        | Command::Drive
        | Command::Narrate
        | Command::Web { .. }
        | Command::Runs { .. }
        | Command::Guard
        | Command::Evaluate { .. }
        | Command::Keygen { .. }
        | Command::Capture { .. } => {
            unreachable!("{}", t!("handled earlier", "已在前面处理"))
        }
        Command::Build(cmd) => return jobs::build(&project,cmd,false),
        Command::Test(cmd) => return jobs::build(&project,cmd,true),
        Command::Jobs { action } => return jobs::run(&project,action),
        Command::Eval { sandbox, keep } => {
            let attestation = attest::evaluate_local(&project, &sandbox, keep)?;
            let env = attestation.body()?.environment;
            println!("{}", tf!("Development evaluation on {} (unsigned, sandbox {})", "开发评估位于 {}（未签名，沙箱 {}）", env.host, env.sandbox));
            return record(&project, &attestation, Trust::Local);
        }
        Command::Submit { ssh, remote } => return submit(&project, ssh, remote),
        Command::Crosscheck { seed, probe, count, dry_run: true, .. } => {
            let mut broken = 0;
            for run in crosscheck::dry_run(&project.root, &probe, seed, count.unwrap_or(1))? {
                if !run.has_reference {
                    println!("{}", tf!("  – {:<28} {} inputs; no reference command, so disagreements cannot be adjudicated", "  – {:<28} {} 份输入；没有参考命令，分歧无法裁决", run.id, run.inputs));
                    continue;
                }
                let missing: Vec<&str> =
                    run.outputs.iter().filter(|(_, lines)| lines.is_none()).map(|(path, _)| path.as_str()).collect();
                let outputs: Vec<String> = run
                    .outputs
                    .iter()
                    .map(|(path, lines)| match lines {
                        Some(lines) => tf!("{path} {lines} lines", "{path} {lines} 行"),
                        None => tf!("{path} not produced", "{path} 没有生成"),
                    })
                    .collect();
                let state = if run.timed_out {
                    t!("reference software timed out", "参考软件超时").to_string()
                } else {
                    tf!("exit code {}", "退出码 {}", run.exit_code.map_or(t!("none", "无").to_string(), |code| code.to_string()))
                };
                // 超时可能是预期中的慢，单独标出，不算写法有问题。
                let suspicious = !run.timed_out && (matches!(run.exit_code, Some(126 | 127)) || missing.len() == run.outputs.len());
                let sampled = if run.sampled > 1 { tf!("; sampled {}, reference software timed out on {}", "；抽样 {} 份，参考软件超时 {} 份", run.sampled, run.timeouts) } else { String::new() };
                broken += suspicious as usize;
                println!("{}", tf!(
                    "  {} {:<28} {} inputs; {state}, {:.2} s; {}{sampled}",
                    "  {} {:<28} {} 份输入；{state}，{:.2} 秒；{}{sampled}",
                    if suspicious { "?" } else if run.timed_out { "…" } else { "✓" },
                    run.id,
                    run.inputs,
                    run.seconds,
                    outputs.join(t!(", ", "，"))
                ));
                if suspicious && !run.stderr.is_empty() {
                    println!("{}", tf!("      stderr: {}", "      标准错误：{}", run.stderr));
                }
            }
            println!();
            println!("{}", t!("The dry run only runs the reference command and creates no records. Check the ones marked ?: the command was not found, or none of the declared outputs was produced; … means the reference software timed out.", "试跑只运行参考命令，没有建记录。? 请核对：命令找不到，或声明的输出一个都没有生成；… 是参考软件超时。"));
            println!("{}", t!("Add --count N to sample the first N inputs of each probe and estimate the reference software's timeout rate.", "加 --count N 可以对每个探测的前 N 份输入抽样，估计参考软件的超时率。"));
            if broken > 0 {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Crosscheck { peer, seed, count, probe, sandbox, no_minimize, keep, .. } => {
            let against = if peer.is_some() { t!("the shadow implementation", "对照实现") } else { t!("the reference software", "参考软件") };
            let mut progress = |tally: &crosscheck::ProbeTally| {
                let mut notes = Vec::new();
                for (count, what) in [
                    (tally.candidate_wrong, t!("implementation disagrees with the reference software", "实现与参考软件不一致")),
                    (tally.unresolved, t!("unresolved inputs", "未裁定输入")),
                    (tally.peer_wrong, t!("shadow implementation disagrees with the reference software", "对照实现与参考软件不一致")),
                    (tally.reference_timeout, t!("reference software timed out", "参考软件超时")),
                ] {
                    if count > 0 {
                        notes.push(tf!("{what}: {count}", "{what} {count}"));
                    }
                }
                let mark = if tally.disagreements() == 0 { "✓" } else { "✗" };
                let notes = if notes.is_empty() { String::new() } else { tf!("; {}", "；{}", notes.join(t!(", ", "，"))) };
                println!("{}", tf!("  {mark} {:<28} agree {} / {}{notes}", "  {mark} {:<28} 一致 {} / {}{notes}", tally.id, tally.agree, tally.inputs));
            };
            let record = crosscheck::run(crosscheck::Options {
                root: project.root.clone(),
                peer: peer.map(&beside),
                seed,
                count,
                only: probe,
                sandbox,
                keep_work: keep,
                minimize: !no_minimize,
                progress: &mut progress,
            })?;
            let (inputs, bad) = (record.inputs(), record.disagreements());
            let unresolved: usize = record.probes.iter().map(|p| p.unresolved).sum();
            let timeouts: usize = record.probes.iter().map(|p| p.reference_timeout).sum();
            let title = if unresolved > 0 {
                let confirmed = bad - unresolved;
                tf!("Cross-check: {inputs} inputs, {confirmed} confirmed implementation errors, {unresolved} unresolved",
                    "交叉检验：{inputs} 份输入，确认实现有误 {confirmed} 份，未裁定 {unresolved} 份")
            } else if bad == 0 && record.peer_wrong() > 0 {
                tf!("Cross-check: {inputs} inputs, only the shadow implementation differs from the reference",
                    "交叉检验：{inputs} 份输入，仅对照实现与参考软件有分歧")
            } else if bad == 0 {
                tf!("Cross-check: {inputs} inputs, no disagreement with {against}", "交叉检验：{inputs} 份输入，与{against}没有分歧")
            } else {
                tf!("Cross-check: {bad} of {inputs} inputs disagree (against {against})", "交叉检验：{inputs} 份输入里 {bad} 份有分歧（与{against}比）")
            };
            let mut notes = vec![tf!("seed {seed}, the reference software adjudicated {}", "种子 {seed}，参考软件裁决 {} 份", record.reference_ran())];
            if record.peer_wrong() > 0 {
                notes.push(tf!("the shadow implementation disagrees with the reference software on {}", "对照实现有 {} 份与参考软件不一致", record.peer_wrong()));
            }
            if !record.created().is_empty() {
                notes.push(tf!("new findings: {}", "新建发现 {}", record.created().join(t!(", ", "、"))));
            }
            if timeouts > 0 {
                notes.push(tf!("reference timed out on {timeouts} inputs", "参考软件超时 {timeouts} 份"));
            }
            if !record.complete {
                notes.push(t!("incomplete cross-check", "交叉检验未完整覆盖").to_string());
            }
            events::record(&project, "crosscheck", title.as_str(), notes.join(t!("; ", "；")));
            println!();
            println!("{title}");
            println!("{}", notes.join(t!("; ", "；")));
            if !record.now_passing.is_empty() {
                println!("{}", tf!("Findings with no disagreement this time, to be closed after verification: {}", "这次没有再出现分歧、等待核实后关闭的发现：{}", record.now_passing.join(t!(", ", "、"))));
            }
            if bad > 0 {
                if !record.created().is_empty() {
                    println!("{}", tf!("See the new findings and reproduction inputs under {}", "新发现的复现输入保存在 {} 下", crosscheck::REPRO_DIR));
                }
                if timeouts > 0 {
                    println!("{}", t!("Rerun affected probes to obtain the missing reference results.", "请重跑受影响的探测，核实缺失的参考结果。"));
                }
                return Ok(ExitCode::from(1));
            }
        }
        Command::Bench { bench: only, repeat, no_baselines, keep } => {
            let mut progress = |result: &bench::BenchResult| {
                let candidate = &result.candidate;
                if !candidate.ok() {
                    println!("{}", tf!("  ✗ {:<24} the implementation did not finish: {}", "  ✗ {:<24} 实现没有跑完：{}", result.id, candidate.failed));
                    return;
                }
                let ipc = candidate.counters.ipc().map_or(String::new(), |ipc| tf!(", IPC {ipc:.2}", "，IPC {ipc:.2}"));
                let verified = match result.verified {
                    Some(true) => t!(", output verified", "，输出已校验"),
                    Some(false) => t!(", output verification failed", "，输出校验未通过"),
                    None => t!(", output not verified", "，输出未校验"),
                };
                println!("{}", tf!(
                    "  {} {:<24} implementation {:.3} s (best of {} runs){ipc}{verified}",
                    "  {} {:<24} 实现 {:.3} 秒（{} 次取最短）{ipc}{verified}",
                    if result.verified == Some(false) { "✗" } else { "✓" },
                    result.id,
                    candidate.seconds_min,
                    candidate.runs
                ));
                for baseline in &result.baselines {
                    if baseline.ok() {
                        let ratio = candidate.seconds_min / baseline.seconds_min;
                        let digits = if ratio < 0.095 { 4 } else { 2 };
                        println!("{}", tf!(
                            "      {:<22} {:.3} s; the implementation takes {ratio:.digits$} times as long",
                            "      {:<22} {:.3} 秒；实现的用时是它的 {ratio:.digits$} 倍",
                            baseline.name, baseline.seconds_min
                        ));
                    } else {
                        println!("{}", tf!("      {:<22} did not finish: {}", "      {:<22} 没有跑完：{}", baseline.name, baseline.failed));
                    }
                }
                let total: f64 = candidate.stages.iter().map(|stage| stage.seconds).sum();
                if total > 0.0 {
                    let shares: Vec<String> = candidate
                        .stages
                        .iter()
                        .map(|stage| format!("{} {:.0}%", stage.name, stage.seconds / total * 100.0))
                        .collect();
                    println!("{}", tf!("      stages: {}", "      各阶段：{}", shares.join(t!(", ", "，"))));
                }
            };
            let record = bench::run(bench::Options {
                root: &project.root,
                only: &only,
                repeat,
                skip_baselines: no_baselines,
                keep_work: keep,
                progress: &mut progress,
            })?;
            println!();
            println!("{}", tf!("Measured on: {}", "测量机器：{}", record.machine.label()));
            if record.machine.counters.is_empty() {
                println!("{}", t!("Hardware counters are not available on this machine (on Linux they need perf)", "这台机器上拿不到硬件计数器（Linux 上需要 perf）"));
            }
            let summary = report::summarize(&project)?;
            if let Some(evidence) = &summary.bench {
                for change in &evidence.changes {
                    println!("{}", tf!(
                        "Compared with the previous version of the code: {} took {:.3} s → {:.3} s ({:.2}×)",
                        "与上一版代码相比：{} 用时 {:.3} 秒 → {:.3} 秒（变为 {:.2} 倍）",
                        change.id,
                        change.before,
                        change.after,
                        change.factor()
                    ));
                }
            }
            if !summary.hints.is_empty() {
                println!();
                println!("{}", t!("Hints:", "提示："));
                for hint in &summary.hints {
                    println!("  - {hint}");
                }
            }
            let slowest = record
                .benches
                .iter()
                .filter(|result| result.candidate.ok())
                .map(|result| tf!("{} {:.3} s", "{} {:.3} 秒", result.id, result.candidate.seconds_min))
                .collect::<Vec<_>>()
                .join(t!(", ", "，"));
            events::record(&project, "bench", tf!("Benchmarks: {}", "基准：{} 条", record.benches.len()), slowest);
            println!();
            println!("{}", tf!("Records saved to {}/. This is performance evidence and does not count toward the report's verdict", "记录已保存到 {}/。这是性能证据，不计入报告的结论", bench::RUNS_DIR));
        }
        Command::Advice { command } => match command {
            AdviceCommand::New { title, kind, changes_results, basis, gain, cost } => {
                let by = actor_label(&events::current_actor(&project));
                let path = advice::create(
                    &project,
                    &advice::New {
                        title: &title,
                        kind: &kind,
                        changes_results: &changes_results,
                        basis: &basis,
                        gain: &gain,
                        cost: &cost,
                        by: &by,
                    },
                )?;
                let rel = path.strip_prefix(&project.root).unwrap_or(&path);
                let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                events::record(&project, "advice", tf!("New advice {id}", "新建建议 {id}"), title.as_str());
                println!("{}", rel.display());
            }
            AdviceCommand::List => {
                for advice in advice::load_all(&project)? {
                    println!("{}", tf!(
                        "{:<6} {:<12} {:<18} {}  [{}]",
                        "{:<6} {:<6} {:<8} {}  [{}]",
                        advice.id,
                        advice.kind_label(),
                        advice.status_label(),
                        advice.title,
                        advice.effect.label()
                    ));
                    for problem in &advice.problems {
                        println!("       ! {problem}");
                    }
                }
            }
        },
        Command::Decide { id, decision, by, note } => {
            let (title, ruling) = decide::record(&project, &events::current_actor(&project), &id, &decision, &by, &note)?;
            println!("{}", tf!("Recorded: {id} ({title}) → {}, decided by {}", "已记录：{id}（{title}）→ {}，决定人 {}", ruling.decision, ruling.by));
        }
        Command::Ask { id, question } => {
            if let Some(question) = question {
                let root = project.root.canonicalize().unwrap_or_else(|_| project.root.clone());
                // 从哪个工作目录启动过运行，就用那里的模型设置。
                let workdir = root.ancestors().skip(1).find(|dir| dir.join(launch::RUNS_DIR).is_dir()).or(root.parent()).unwrap_or(&root).to_path_buf();
                let config = launch::load_config(&workdir);
                eprintln!("{}", tf!("Asking {}; this can take a few minutes…", "正在问 {}，可能要几分钟…", if config.model.is_empty() { launch::agent_label(&config.agent) } else { &config.model }));
                let turn = inquiry::ask(&project, &workdir, &config, &launch::detect(&config.gateway), &id, &question)?;
                println!("{}", turn.answer);
                return Ok(ExitCode::SUCCESS);
            }
            let asked = inquiry::of(&project, &id);
            if asked.turns.is_empty() {
                println!("{}", tf!("Nothing was asked about {id} yet: veriport ask {id} \"<question>\"", "还没有追问过 {id}：veriport ask {id} \"<问题>\""));
            }
            for turn in &asked.turns {
                let answer = [&turn.answer, &turn.problem].into_iter().find(|text| !text.is_empty()).map_or(t!("(still looking)", "（还在查）"), String::as_str);
                println!("{} · {}\n{answer}\n", turn.question, turn.at);
            }
        }
        Command::Issue { command } => match command {
            IssueCommand::New { title, kind, evidence, impact, affects_results, handling, related } => {
                let found_by = actor_label(&events::current_actor(&project));
                let path = refissue::create(
                    &project,
                    &refissue::New {
                        title: &title,
                        kind: &kind,
                        evidence: &evidence,
                        impact: &impact,
                        affects_results: &affects_results,
                        handling: &handling,
                        related: &related,
                        found_by: &found_by,
                    },
                )?;
                let rel = path.strip_prefix(&project.root).unwrap_or(&path);
                let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                events::record(&project, "issue", tf!("Recorded an issue in the reference software itself: {id}", "记下参考软件自身的问题 {id}"), title.as_str());
                println!("{}", rel.display());
            }
            IssueCommand::List => {
                for issue in refissue::load_all(&project)? {
                    println!("{}", tf!(
                        "{:<6} {:<14} {}  [affects scientific results: {}; {}; {}]",
                        "{:<6} {:<10} {}  [影响科学结果：{}；{}；{}]",
                        issue.id,
                        issue.kind_label(),
                        issue.title,
                        issue.affects_label(),
                        issue.handling_label(),
                        issue.decision_label()
                    ));
                    for problem in &issue.problems {
                        println!("       ! {problem}");
                    }
                }
            }
        },
        Command::Shadow { target } => {
            let target = beside(target);
            let outcome = shadow::prepare(&project, &target)?;
            if outcome.created {
                events::record(&project, "shadow", t!("Created the working copy for the shadow implementation", "建立对照实现的工作副本"), target.display().to_string());
                println!("{}", tf!("Created the copy for the shadow implementation: {} ({} files)", "已建立对照实现的副本：{}（{} 个文件）", target.display(), outcome.copied));
                if outcome.unsealed > 0 {
                    println!("{}", tf!("Skipped {} unsealed evidence files. Sync again after sealing.", "已跳过 {} 个未封存的证据文件，后续封存后再同步。", outcome.unsealed));
                }
                if outcome.left_out > 0 {
                    println!("{}", tf!("{} implementation files were left out. The copy is best created before the first implementation is started", "没有带过去的实现文件 {} 个。副本最好在第一份实现动笔之前建立", outcome.left_out));
                }
                println!("{}", t!("Next: have another implementer (preferably a different model) work in the copy; it should not read this project's src/", "下一步：让另一个实现 Agent（最好换一个模型）在副本里工作，它不应读取本项目的 src/"));
            } else {
                println!("{}", tf!("Synced the contract, spec and acceptance evidence: {} files updated", "已同步契约、规格和验收证据：更新 {} 个文件", outcome.copied));
            }
        }
        Command::Log { limit, only } => {
            let group = match only.as_deref() {
                None => None,
                Some("eval") => Some(Group::Eval),
                Some("denied") => Some(Group::Denied),
                Some("agent") => Some(Group::Agent),
                Some(other) => bail!("{}", tf!("unknown kind {other}; choose one of: eval | denied | agent", "未知的类别 {other}，可选：eval | denied | agent")),
            };
            let all: Vec<_> = events::load(&project).into_iter().filter(|e| group.is_none_or(|g| e.group() == g)).collect();
            let skip = limit.map_or(0, |limit| all.len().saturating_sub(limit));
            let mut date = String::new();
            for event in &all[skip..] {
                if event.date() != date {
                    date = event.date().to_string();
                    println!("── {date}");
                }
                println!("{}", tf!("{}  {:<12} {}", "{}  {:<10} {}", event.clock(), actor_label(&event.actor), event.title));
                if let Some(brief) = &event.eval {
                    let layers: Vec<String> = Layer::ALL
                        .into_iter()
                        .zip(&brief.layers)
                        .map(|(layer, (passed, total))| format!("{} {passed}/{total}", layer.label()))
                        .collect();
                    println!("          {}", layers.join("  "));
                    for failed in &brief.failed {
                        let stage = if failed.stage.is_empty() { String::new() } else { tf!(" (first diverging stage {})", "（首个分歧阶段 {}）", failed.stage) };
                        println!("          ✗ {} · {} · {}{stage}", failed.case, failed.layer, failed.name);
                    }
                }
                if !event.detail.is_empty() {
                    println!("          {}", event.detail);
                }
            }
            if all.is_empty() {
                println!("{}", t!("No events yet", "还没有事件"));
            }
        }
        Command::Approve { by } => {
            let files = decide::approve(&project, &events::current_actor(&project), &by)?;
            println!("{}", tf!("Contract approved and locked (approved by: {by}, {files} files)", "契约已批准并锁定（批准人：{by}，{files} 个文件）"));
            print_relaxed(&veriport_core::relaxed::list(&project)?);
        }
        Command::Relock { by } => {
            if by.trim().is_empty() || by == "auto" {
                bail!("{}", t!("relock needs the researcher's own name", "relock 需要研究者本人的姓名"));
            }
            let lock = lock::relock(&project, &by)?;
            events::record(&project, "relock", t!("Researcher relocked the contract and evidence", "研究者重新锁定契约和证据"), tf!("approved by {by}", "批准人 {by}"));
            snapshots::record(&project, Moment::Relock, &by, None);
            println!("{}", tf!("Relocked (approved by: {by}, {} evidence files)", "已重新锁定（批准人：{by}，证据文件 {} 个）", lock.evidence.len()));
        }
        Command::Recover { git: true, apply, .. } => {
            println!("{}", snapshots::recover_git(&project, apply)?);
        }
        Command::Recover { apply, milestone, from, .. } => {
            let source = from.map(beside);
            let plan = veriport_core::evidence::recover(&project, milestone.as_deref(), source.as_deref(), apply)?;
            println!("{}", serde_json::to_string_pretty(&plan)?);
            if apply { lock::require_intact(&project)?; }
        }
        Command::RouteQuestion { id, kind } => {
            use veriport_core::rulings::{route_question, WorkKind};
            let route = match kind {
                RaiseKind::Engineering => Some(WorkKind::Engineering),
                RaiseKind::Evaluation => Some(WorkKind::Evaluation),
                RaiseKind::Research => None,
            };
            route_question(&project, &id, route)?;
            println!("{}", tf!("Updated category for {id}. Queue and rulings unchanged.", "已更新 {id} 的分类，原问题和裁决保持不变。"));
        }
        Command::Raise{question,milestone,options,related,kind}=>{
            kind.record(&project,milestone.as_deref(),&question,&options,&related)?;
        }
        Command::Validate(selection) => {
            use veriport_core::eval::validation;
            let audit = if selection.with_controls.is_empty() {
                let selected = validation::declarations(&project, selection.milestone.as_deref())?;
                validation::inspect(&project, &selected)?
            } else {
                validation::inspect_prepared(&project, &selection.ids())?
            };
            println!("{}",serde_json::to_string_pretty(&audit)?);
            for signal in veriport_core::oversight::validation_signals(&audit) {
                veriport_core::oversight::record(&project, &signal);
            }
            if !audit.conflicts.is_empty() {
                if let Some(id) = &selection.milestone {
                    suggest_controls(&project, id);
                }
            } else if !audit.reference_alerts.is_empty() {
                eprintln!("{}", t!("The reference failed controls. Check their basis. These alerts alone do not block sealing.", "参考软件未通过部分对照。请核实依据，这些异常本身不阻止封存。"));
            }
            return Ok(if audit.conflicts.is_empty() && audit.reference_alerts.is_empty(){ExitCode::SUCCESS}else{ExitCode::FAILURE});
        }
        Command::Prepare { milestone, files } => {
            let n = veriport_core::evidence::prepare(&project, &milestone, &files)?;
            println!("{}", tf!("Prepared {n} files for {milestone}", "已为 {milestone} 准备 {n} 个文件"));
        }
        Command::Seal(selection) => {
            let (added, survey) = match selection.milestone.as_deref() {
                Some(_) if !selection.with_controls.is_empty() => veriport_core::evidence::seal_many(&project, &selection.ids())?,
                Some(id) => veriport_core::evidence::seal(&project, id)?,
                None => steady::seal(&project)?,
            };
            if !added.is_empty() {
                let shown: Vec<&str> = added.iter().take(6).map(String::as_str).collect();
                let more = if added.len() > shown.len() { tf!(" and more, {} in total", " 等 {} 个", added.len()) } else { String::new() };
                events::record(&project, "seal", tf!("Sealed {} evidence files", "封存 {} 个证据文件", added.len()), format!("{}{more}", shown.join(t!(", ", "、"))));
            }
            println!("{}", tf!("Sealed {} new files", "新封存 {} 个文件", added.len()));
            if !selection.with_controls.is_empty() {
                let ids = selection.with_controls.join(", ");
                println!("{}", tf!("Included controls for {ids}. Prepare their remaining cases in new files.", "本次包含 {ids} 的科学对照。请另增文件补齐各阶段剩余用例。"));
            }
            for rel in added {
                println!("  {rel}");
            }
            for msg in &survey.relations.unverified {println!("{}",tf!("Reference not verified: {msg}","参考关系未验证：{msg}"));}
            for msg in &survey.relations.reference_alerts {println!("{}",tf!("Reference failed scientific check: {msg}","参考软件未通过科学检验：{msg}"));}
            if !survey.once.is_empty() {
                println!("{}", tf!(
                    "note: the reference software ran only once for these cases, so it is not known whether it reproduces its own output: {}",
                    "提示：这些用例的参考软件只运行过一次，不知道它自己能不能复现：{}",
                    survey.once.join(t!(", ", "、"))
                ));
            }
        }
        Command::Check => {
            let check = lock::check(&project)?;
            for rel in &check.modified {
                println!("{}", tf!("modified  {rel}", "被修改  {rel}"));
            }
            for rel in &check.missing {
                println!("{}", tf!("deleted   {rel}", "被删除  {rel}"));
            }
            for rel in &check.unsealed {
                println!("{}", tf!("unsealed  {rel}", "未封存  {rel}"));
            }
            if !check.intact() {
                println!("{}", t!("The locked acceptance criteria were changed", "已锁定的验收标准被改动"));
                return Ok(ExitCode::from(1));
            }
            println!("{}", tf!("Locked files are intact ({} evidence files, {} unsealed)", "已锁定的文件完好（证据文件 {} 个，未封存 {} 个）", check.sealed, check.unsealed.len()));
        }
        Command::Supervise { json } => {
            // The launcher uses English for machine-facing commands. Automatic
            // auditor recommendations go into the researcher's timeline.
            let inspect = || veriport_core::oversight::inspect(&project);
            let view = if json && std::env::var_os(events::RUN_ENV).is_some() {
                lang::with(branches::home(&project).report_lang(), inspect)?
            } else {
                inspect()?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                println!("{}", view.describe());
            }
        }
        Command::Status => print_summary(&report::summarize(&project)?),
        Command::Lang { language } => {
            if let Some(language) = language {
                project.set_report_lang(parse_lang(&language)?)?;
            }
            let lang = project.report_lang();
            println!("{}", tf!("Report language: {} ({})", "报告语言：{}（{}）", lang.code(), lang.name()));
        }
        Command::Report { gate, language } => {
            let summary = match language {
                Some(language) => report::write_in(&project, parse_lang(&language)?)?,
                None => report::write(&project)?,
            };
            events::record(&project, "report", tf!("Report: {}", "报告：{}", summary.verdict.label()), summary.blockers.join(t!("; ", "；")));
            println!("{}", t!("Wrote validation/REPORT.md", "已生成 validation/REPORT.md"));
            println!("{}", tf!("Verdict: {}", "结论：{}", summary.verdict.label()));
            println!("{}",summary.science_text());
            print_relaxed(&summary.relaxed);
            for blocker in &summary.blockers {
                println!("  - {blocker}");
            }
            let pending = summary.reference_issues_pending();
            let advice_open = summary.advice.iter().filter(|advice| advice.open()).count();
            if pending > 0 || advice_open > 0 {
                println!("{}", tf!("For the researcher to decide once the port agrees: {pending} issues in the reference software itself pending decision, {advice_open} advice items pending decision", "一致之后由研究者决定：参考软件自身的问题 {pending} 条待决定，建议 {advice_open} 条待决定"));
            }
            if gate && summary.verdict != Verdict::MeetsContract {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Worth { command: None } => {
            let gate = print_worth(&project)?;
            if gate.blocks() || matches!(gate, Gate::NotAssessed) {
                return Ok(ExitCode::from(1));
            }
            // 画像交付之后、起草契约之前会运行这个命令：在这里发现漏读的文档还不晚。
            if !lock::is_locked(&project) {
                veriport_core::sources::require_collected(&project)?;
            }
        }
        Command::Worth {
            command: Some(WorthCommand::Set { maintenance, maintenance_evidence, efficiency, efficiency_evidence, alternative, note }),
        } => {
            let recorded = worth::set(
                &project,
                worth::Worth {
                    maintenance: worth::Maintenance::parse(&maintenance)?,
                    maintenance_evidence,
                    efficiency: worth::Efficiency::parse(&efficiency)?,
                    efficiency_evidence,
                    alternatives: alternative,
                    note,
                    by: actor_label(&events::current_actor(&project)),
                    at: String::new(),
                },
            )?;
            events::record(
                &project,
                "worth",
                tf!("Value of rewriting: {}", "重写的价值：{}", recorded.value().label()),
                recorded.because(),
            );
            let gate = print_worth(&project)?;
            if gate.blocks() {
                println!("{}", t!("The workflow stops here: do not draft the contract; generate the report (veriport report) and tell the user this assessment.", "流程在这里停下：不要起草契约，生成报告（veriport report）并把这个判断告诉用户。"));
                return Ok(ExitCode::from(1));
            }
        }
        Command::Thickness { against } => {
            let mut columns = vec![(project.root.clone(), report::summarize(&project)?)];
            for dir in against {
                let other = Project::discover(&dir)?;
                columns.push((other.root.clone(), report::summarize(&other)?));
            }
            for (index, (root, summary)) in columns.iter().enumerate() {
                let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                println!("{}", tf!("[{}] {name}: {}", "[{}] {name}：{}", index + 1, summary.verdict.label()));
            }
            println!();
            let tables: Vec<_> =
                columns.iter().map(|(_, summary)| summary.thickness.rows(&summary.acceptance.thickness)).collect();
            for row in 0..tables[0].len().min(tables.iter().map(Vec::len).min().unwrap_or(0)) {
                println!("{}", tables[0][row].0);
                for (index, table) in tables.iter().enumerate() {
                    let (_, value, floor) = &table[row];
                    let floor = if floor == "—" { String::new() } else { tf!(" (contract floor {floor})", "（契约下限 {floor}）") };
                    println!("  [{}] {value}{floor}", index + 1);
                }
            }
            let (_, own) = &columns[0];
            let short = own.thickness.shortfalls(&own.acceptance.thickness);
            println!();
            if own.acceptance.thickness.is_empty() {
                println!("{}", t!("The contract sets no floor (acceptance.thickness); these numbers are for comparison only and do not affect the verdict.", "契约没有规定下限（acceptance.thickness），这些数字只供比较，不影响结论。"));
            } else if short.is_empty() {
                println!("{}", t!("Meets the floors set by the contract.", "达到了契约规定的下限。"));
            } else {
                for line in &short {
                    println!("{}", tf!("Below the contract floor: {line}", "低于契约下限：{line}"));
                }
                return Ok(ExitCode::from(1));
            }
        }
        Command::Corpus { command } => {
            let library = corpus::library_dir();
            let pairs = |map: &[String]| -> Result<Vec<(String, String)>> {
                map.iter()
                    .map(|pair| match pair.split_once('=') {
                        Some((from, to)) if !from.is_empty() && !to.is_empty() => Ok((from.to_string(), to.to_string())),
                        _ => bail!("{}", tf!("--map takes NAME_IN_LIBRARY=NAME_IN_PROJECT, got {pair}", "--map 的写法是 库里的名字=本项目里的名字，收到的是 {pair}")),
                    })
                    .collect()
            };
            let print_unmatched = |entries: &[corpus::Entry]| {
                if entries.is_empty() {
                    return;
                }
                println!("{}", tf!("No local probe to apply, {} entries:", "找不到可套用的本地探测，{} 条：", entries.len()));
                for entry in entries {
                    println!("{}", tf!("  – {}; files {}", "  – {}；文件 {}", entry.describe(), entry.files.join(t!(", ", "、"))));
                }
                println!("{}", t!("  A template is a probe in this project with mutate and a reference command; the entry must provide the files it mutates.", "  模板是本项目里带 mutate、有参考命令的探测，它要变异的文件得由条目提供。"));
                println!("{}", t!("  If file names differ, use --map NAME_IN_LIBRARY=NAME_IN_PROJECT; if no template fits, write a probe first and then name it with --like.", "  文件名不同就用 --map 库里的名字=本项目里的名字；没有合适的模板就先写一个探测，再用 --like 指定。"));
            };
            let print_shelves = |status: &corpus::Status| {
                if status.other_shelves.is_empty() {
                    return;
                }
                let names: Vec<String> =
                    status.other_shelves.iter().map(|(name, count)| tf!("{name} ({count} entries)", "{name}（{count} 条）")).collect();
                println!("{}", tf!("Other shelves in the library: {}. If one of them is the same reference software, add --shelf <name>.", "库里别的格：{}。是同一个参考软件就加 --shelf <名字>。", names.join(t!(", ", "、"))));
            };
            match command {
                CorpusCommand::Export { shelf, max_mb } => {
                    let exported = corpus::export(&project, &library, shelf.as_deref(), max_mb * 1024 * 1024)?;
                    for entry in &exported.added {
                        println!("{}", tf!("  + {}; files {}", "  + {}；文件 {}", entry.describe(), entry.files.join(t!(", ", "、"))));
                    }
                    for (what, why) in &exported.skipped {
                        println!("{}", tf!("  – {what} not added to the library: {why}", "  – {what} 没有入库：{why}"));
                    }
                    let title = tf!("Probe library: {} entries added, {} already in the library", "探测库：新入库 {} 条，已在库里 {} 条", exported.added.len(), exported.known);
                    events::record(&project, "corpus", title.as_str(), tf!("reference software {}", "参考软件 {}", exported.reference));
                    println!("{}", tf!("{title} (reference software {}, library at {})", "{title}（参考软件 {}，库在 {}）", exported.reference, library.display()));
                }
                CorpusCommand::Status { shelf, like, map } => {
                    let options = corpus::Options { shelf, like, map: pairs(&map)?, max_count: 0 };
                    let status = corpus::status(&project, &library, &options)?;
                    println!("{}", tf!("Probe library {}, reference software {}", "探测库 {}，参考软件 {}", status.library.display(), status.reference));
                    println!("{}", tf!(
                        "{} entries in the library: {} imported, {} this project's own, {} ready to import, {} without a template",
                        "库里 {} 条：已导入 {}，本项目自己的 {}，可以导入 {}，没有模板 {}",
                        status.total,
                        status.imported,
                        status.own,
                        status.ready.len(),
                        status.unmatched.len()
                    ));
                    for plan in &status.ready {
                        println!("{}", tf!("  → {}; applying {}", "  → {}；套用 {}", plan.entry.describe(), plan.template));
                    }
                    print_unmatched(&status.unmatched);
                    print_shelves(&status);
                    if status.unexported > 0 {
                        println!("{}", tf!("{} inputs of this project are not in the library yet (veriport corpus export)", "本项目还有 {} 条输入没有入库（veriport corpus export）", status.unexported));
                    }
                    if !status.ready.is_empty() {
                        println!("{}", t!("There are entries ready to import: veriport corpus import", "有可以导入的条目：veriport corpus import"));
                        return Ok(ExitCode::from(1));
                    }
                }
                CorpusCommand::Import { shelf, like, map, max_count } => {
                    let options = corpus::Options { shelf, like, map: pairs(&map)?, max_count };
                    let imported = corpus::import(&project, &library, &options)?;
                    let Some(file) = &imported.file else {
                        println!("{}", tf!("Nothing to import ({} entries in the library, {} imported, {} this project's own)", "没有可以导入的条目（库里 {} 条，已导入 {}，本项目自己的 {}）", imported.status.total, imported.status.imported, imported.status.own));
                        print_unmatched(&imported.status.unmatched);
                        print_shelves(&imported.status);
                        return Ok(ExitCode::SUCCESS);
                    };
                    let mut all = Vec::new();
                    for (plan, ids) in imported.status.ready.iter().zip(&imported.probes) {
                        println!("{}", tf!("  + {} ← {}; applying {}", "  + {} ← {}；套用 {}", ids.join(t!(", ", "、")), plan.entry.describe(), plan.template));
                        all.extend(ids.iter().cloned());
                    }
                    print_unmatched(&imported.status.unmatched);
                    let title = tf!("Imported {} inputs from the probe library, generated {} probes", "从探测库导入 {} 条输入，生成 {} 个探测", imported.probes.len(), all.len());
                    events::record(&project, "corpus", title.as_str(), file.as_str());
                    println!("{}", tf!("{title}, written to {file}, inputs in {}/", "{title}，写在 {file}，输入在 {}/", corpus::FIXTURES_DIR));
                    println!("{}", t!("Next: do a dry run with veriport crosscheck --dry-run (first fix any probe whose reference command is not found or that produced no output at all), then seal with veriport seal, then run veriport crosscheck.", "下一步：veriport crosscheck --dry-run 试跑（参考命令找不到、输出一个都没生成的要先修），然后 veriport seal 封存，再 veriport crosscheck。"));
                }
            }
        }
        Command::Finding { command } => match command {
            FindingCommand::Checks=>{
                let selected=report::summarize(&project)?.evaluation.filter(|e|!e.stale).context("evaluate the current snapshot first")?;
                for item in selected.outcome.failed(){
                    println!("{}  {}/{}  {}",item.key(),item.total.saturating_sub(item.matched),item.total,item.stage);
                }
            }
            FindingCommand::Link{id,checks}=>{
                println!("{}",serde_json::to_string_pretty(&findings::link_checks(&project,&id,&checks)?)?);
            }
            FindingCommand::New { title, class } => {
                let class = Class::parse(&class).with_context(|| tf!("unknown class {class}", "未知类别 {class}"))?;
                let path = findings::create(&project, &title, class)?;
                let rel = path.strip_prefix(&project.root).unwrap_or(&path);
                let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                events::record(&project, "finding", tf!("New finding {id} ({})", "新建发现 {id}（{}）", class.label()), title.as_str());
                println!("{}", rel.display());
            }
            FindingCommand::List => {
                for finding in findings::load_all(&project)? {
                    println!("{}", tf!(
                        "{:<6} {:<22} {:<8} {:<10} {}",
                        "{:<6} {:<14} {:<8} {:<6} {}",
                        finding.id,
                        finding.class.label(),
                        finding.severity,
                        finding.status.label(),
                        finding.title
                    ));
                    for problem in &finding.problems {
                        println!("       ! {problem}");
                    }
                    for (key,id) in &finding.related_checks{println!("       {id} = {key}");}
                    if let Some(ruling) = finding.ruling.as_ref().filter(|_| finding.problems.is_empty()) {
                        println!("{}", tf!("       researcher {} ruled: {} ({})", "       研究者 {} 裁决：{}（{}）", ruling.by, ruling.decision, ruling.at));
                    }
                }
            }
        },
        Command::Milestone { id, status } => {
            // 停滞的里程碑不能靠改状态绕过去：由研究者答复那个事项（veriport decide，或“决定”页）。
            if status != "blocked" {
                if let Some(reason) = effort::halted(&project, &id)? {
                    bail!("{reason}");
                }
            }
            project.set_milestone(&id, &status)?;
            events::record(&project, "milestone", tf!("Milestone {id} → {}", "里程碑 {id} → {}", status_label(&status)), "");
            if status == "passed" {
                snapshots::record(&project, Moment::Milestone, &id, None);
            }
            println!("{id} → {}", status_label(&status));
        }
        Command::Branch { command } => return branch::run(&project, command),
        Command::History { regressions: true, .. } => history::show_regressions(&project)?,
        Command::History { from, to, changes, limit, .. } => history::show(&project, from.as_deref(), to.as_deref(), changes, limit)?,
        Command::Rollback { snapshot, dry_run } => history::rollback(&project, &events::current_actor(&project), &snapshot, dry_run)?,
        Command::Tick => {
            let round = project.tick()?;
            events::record(&project, "tick", tf!("Entered iteration {round}", "进入第 {round} 轮"), "");
            println!("{}", tf!("Iteration {round}", "第 {round} 轮"));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// A language named on the command line.
fn parse_lang(text: &str) -> Result<Lang> {
    Lang::parse(text).with_context(|| format!("unknown language {text:?}: use en or zh"))
}

#[cfg(unix)]
fn open_web(dir: &Path, port: Option<u16>, open: bool) -> Result<ExitCode> {
    let given = dir != Path::new(".");
    web::run(given.then_some(dir), port, open)?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(unix))]
fn open_web(_: &Path, _: Option<u16>, _: bool) -> Result<ExitCode> {
    bail!("{}", t!("on Windows use veriport-ui.exe, or veriport hosted connect for a configured Linux service", "Windows 请使用 veriport-ui.exe，或用 veriport hosted connect 连接已配置的 Linux 服务"))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if !matches!(cli.command, Command::Web { .. }) {
        // 网页服务要一直开着：某次运行刚好结束、按键没有送到，不能让它跟着退出。
        veriport_core::quiet_on_closed_pipe();
    }
    let chosen = match (&cli.lang, veriport_core::lang::from_env()) {
        (Some(flag), _) => Lang::parse(flag).ok_or_else(|| flag.clone()),
        (None, Some(env)) => env,
        // 网页和桌面界面记着同一个语言选择。
        (None, None) if matches!(cli.command, Command::Web { .. }) => Ok(veriport_core::prefs::lang().unwrap_or(Lang::En)),
        (None, None) => Ok(Lang::En),
    };
    match chosen {
        Ok(lang) => veriport_core::lang::set_default(lang),
        Err(value) => {
            eprintln!("error: unknown language {value:?}: use en or zh");
            return ExitCode::from(2);
        }
    }
    if matches!(cli.command, Command::Guard) {
        return guard_hook();
    }
    match run(cli) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{}", tf!("error: {error:#}", "错误：{error:#}"));
            ExitCode::from(1)
        }
    }
}
