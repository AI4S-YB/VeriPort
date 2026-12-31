//! The scheduler is the single consumer of the durable queue. Once a command
//! has started, uncertain completion is never retried without a new request.
use super::*;
#[cfg(unix)]
use crate::lock;
use crate::{jobs, rulings};
use std::io::{Seek, SeekFrom};
#[cfg(unix)]
use std::thread::sleep;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    Build,
    Test,
    Eval,
    Crosscheck,
    Bench,
    Submit,
    Report,
}
impl Step {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(serde_json::from_value(s.trim().into())?)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Test => "test",
            Self::Eval => "eval",
            Self::Crosscheck => "crosscheck",
            Self::Bench => "bench",
            Self::Submit => "submit",
            Self::Report => "report",
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Queued,
    Waiting,
    Running,
    Completed,
    Failed,
    Cancelled,
    Unknown,
    Stale,
}
impl Phase {
    pub fn terminal(&self) -> bool {
        !matches!(self, Self::Queued | Self::Waiting | Self::Running)
    }
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Job {
    pub id: String,
    pub steps: Vec<Step>,
    pub question: Option<String>,
    #[serde(default)]
    question_hash: Option<String>,
    pub milestone: Option<String>,
    pub base: String,
    pub created: String,
    pub phase: Phase,
    pub completed: usize,
    pub detail: String,
    pub logs: Vec<String>,
}
fn path(dir: &Path, id: &str) -> Result<PathBuf> {
    jobs::check_id(id)?;
    Ok(dir.join("queue").join(format!("{id}.json")))
}
fn save(dir: &Path, job: &Job) -> Result<()> {
    let active = dir.join("active").join(&job.id);
    if !job.phase.terminal() && !active.try_exists()? {
        storage::atomic(&active, b"")?;
    }
    storage::atomic(&path(dir, &job.id)?, &serde_json::to_vec(job)?)?;
    if job.phase.terminal() && active.try_exists()? {
        fs::remove_file(active)?;
    }
    Ok(())
}
pub(super) fn read(dir: &Path, id: &str) -> Result<Job> {
    let bytes = fs::read(path(dir, id)?).context("unknown scheduler job")?;
    let job: Job = serde_json::from_slice(&bytes)?;
    ensure!(
        job.id == id && job.completed <= job.steps.len(),
        "corrupt scheduler record"
    );
    Ok(job)
}
pub(super) fn status(dir: &Path, id: &str) -> Result<Job> {
    let mut job = read(dir, id)?;
    // Keep log tails out of the queue index and all list responses.
    job.logs.clear();
    for i in 0..job.steps.len() {
        let path = dir.join("queue").join(format!("{id}-{i}.log"));
        if path.is_file() {
            job.logs.push(log_tail(&path)?);
        }
    }
    Ok(job)
}

fn question_hash(target: &Project, id: &str) -> Result<String> {
    let rows = rulings::rows(&crate::branches::home(target));
    let mut items = rows.iter().filter(|(key, _)| key == id);
    let row = items.next().context("unknown question")?;
    ensure!(items.next().is_none(), "duplicate question {id}");
    Ok(crate::lock::hash_bytes(row.1.as_bytes()))
}
pub(super) fn list(dir: &Path) -> Result<Vec<Job>> {
    let folder = dir.join("queue");
    if !folder.exists() {
        return Ok(Vec::new());
    }
    let mut jobs = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_some_and(|s| s == "json") {
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .context("invalid job id")?;
            let mut job = read(dir, id)?;
            job.logs.clear();
            jobs.push(job);
        }
    }
    jobs.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
    Ok(jobs)
}

pub(super) fn enqueue(
    dir: &Path,
    id: String,
    steps: Vec<Step>,
    question: Option<String>,
    expected: Option<String>,
    milestone: Option<String>,
) -> Result<Job> {
    ensure!(
        !steps.is_empty() && steps.len() <= 12,
        "specify 1 to 12 steps"
    );
    if milestone.is_some() {
        ensure!(
            steps
                .iter()
                .all(|s| matches!(s, Step::Build | Step::Test | Step::Eval | Step::Bench)),
            "unsupported operation in a milestone branch"
        );
    }
    let path = path(dir, &id)?;
    // Recovery and simultaneous clients briefly share this lock. Wait only
    // before inspecting the request ID, never retry a dispatch or a write.
    let _create = guard_for(&dir.join("enqueue.lock"), Duration::from_secs(2))?;
    let target = project(milestone.as_deref())?;
    let question_hash = question
        .as_deref()
        .map(|id| question_hash(&target, id))
        .transpose()?;
    if path.try_exists()? {
        let old = read(dir, &id)?;
        // A client with no checkout (including Web) requests the current
        // server snapshot. Reusing an ID cannot transfer a result to new code.
        let requested = match expected {
            Some(base) => base,
            None => copies::base(&target)?,
        };
        ensure!(
            old.steps == steps
                && old.milestone == milestone
                && old.question == question
                && old.question_hash == question_hash
                && requested == old.base,
            "same scheduler ID with different inputs"
        );
        return Ok(old);
    }
    let base = copies::base(&target)?;
    ensure!(
        expected.is_none_or(|s| s == base),
        "the server copy has changed, review the differences"
    );
    let job = Job {
        id,
        steps,
        question_hash,
        question,
        milestone,
        created: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        base,
        phase: Phase::Queued,
        completed: 0,
        detail: String::new(),
        logs: Vec::new(),
    };
    save(dir, &job)?;
    Ok(job)
}
fn cancel_path(dir: &Path, job: &Job) -> PathBuf {
    dir.join("queue").join(format!("{}.cancel", job.id))
}
pub(super) fn cancel(dir: &Path, id: &str) -> Result<Job> {
    let job = read(dir, id)?;
    if !job.phase.terminal() {
        storage::atomic(&cancel_path(dir, &job), b"1")?;
    }
    Ok(job)
}

fn log_tail(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path)?;
    f.seek(SeekFrom::Start(
        f.metadata()?.len().saturating_sub(16 * 1024),
    ))?;
    let mut bytes = Vec::new();
    f.take(16 * 1024).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(unix)]
fn advance(dir: &Path, job: &mut Job) -> Result<()> {
    let cancel = cancel_path(dir, job);
    if cancel.exists() {
        job.phase = Phase::Cancelled;
        job.detail = "cancelled before dispatch".into();
        return save(dir, job);
    }
    let Some(step) = job.steps.get(job.completed).copied() else {
        job.phase = Phase::Completed;
        return save(dir, job);
    };
    let Ok(_writer) = guard(&dir.join("writer.lock")) else {
        return Ok(());
    };
    if agent_running()? {
        return Ok(());
    }
    if let Some(id) = &job.question {
        let home = Project { root: workspace()? };
        if question_hash(&home, id).ok().as_ref() != job.question_hash.as_ref()
            || job.question_hash.is_none()
        {
            job.phase = Phase::Stale;
            job.detail = format!("question {id} changed, check the decision before resubmitting");
            return save(dir, job);
        }
        if !rulings::load(&home).contains_key(id) {
            if job.phase != Phase::Waiting {
                job.phase = Phase::Waiting;
                job.detail = format!("waiting for {id}");
                save(dir, job)?;
            }
            return Ok(());
        }
    }
    let target = project(job.milestone.as_deref())?;
    if copies::base(&target)? != job.base {
        job.phase = Phase::Stale;
        job.detail = "the source, contract or evidence changed".into();
        return save(dir, job);
    }
    job.phase = Phase::Running;
    job.detail = step.name().into();
    save(dir, job)?;
    let path = dir
        .join("queue")
        .join(format!("{}-{}.log", job.id, job.completed));
    let log = storage::private_new(&path)?;
    let mut cmd = crate::background_command(std::env::current_exe()?);
    cmd.current_dir(&target.root)
        .arg("-C")
        .arg(&target.root)
        .arg(step.name())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .env_remove("CARGO_TARGET_DIR");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent = std::process::id();
        cmd.process_group(0);
        // SAFETY: only syscalls with scalar arguments after fork.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0
                    || libc::getppid() as u32 != parent
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    let timeout = std::env::var("VERIPORT_SCHEDULER_TIMEOUT")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(3600)
        .clamp(1, 86400);
    let result = loop {
        if let Some(exit) = child.try_wait()? {
            break Some(exit);
        }
        if cancel.exists() || start.elapsed().as_secs() >= timeout {
            jobs::stop(&mut child);
            break None;
        }
        sleep(Duration::from_millis(100));
    };
    if cancel.exists() {
        job.phase = Phase::Cancelled;
        job.detail =
            "scheduler stopped; check the worker job ID for any detached computation".into();
    } else if let Some(exit) = result {
        if !exit.success() {
            job.phase = Phase::Failed;
            job.detail = format!("{}: {exit}", step.name());
        } else if copies::base(&target)? != job.base || lock::require_intact(&target).is_err() {
            job.phase = Phase::Stale;
            job.detail = "inputs changed while the step was running".into();
        } else {
            job.completed += 1;
            job.phase = if job.completed == job.steps.len() {
                Phase::Completed
            } else {
                Phase::Queued
            };
            job.detail.clear();
        }
    } else {
        job.phase = Phase::Unknown;
        job.detail = "scheduler timeout; reconcile the last step before retrying".into();
    }
    save(dir, job)
}

#[cfg(unix)]
pub(super) fn run(dir: &Path) -> Result<()> {
    let active = dir.join("active");
    storage::private_dir(&active)?;
    {
        let _create = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("enqueue.lock"))?;
        _create.lock()?;
        for mut job in list(dir)? {
            if job.phase == Phase::Running {
                job.phase = Phase::Unknown;
                job.detail =
                    "scheduler restarted during dispatch; inspect worker logs before retrying"
                        .into();
            }
            if !job.phase.terminal() || active.join(&job.id).exists() || job.phase == Phase::Unknown
            {
                save(dir, &job)?;
            }
        }
    }
    loop {
        let mut waiting = Vec::new();
        for item in fs::read_dir(&active)? {
            let name = item?.file_name();
            let Some(id) = name.to_str().filter(|id| jobs::check_id(id).is_ok()) else {
                continue;
            };
            if path(dir, id)?.is_file() {
                let job = read(dir, id)?;
                if !job.phase.terminal() {
                    waiting.push(job);
                }
            }
        }
        waiting.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
        for mut job in waiting {
            if let Err(error) = advance(dir, &mut job) {
                job.phase = if job.phase == Phase::Running {
                    Phase::Unknown
                } else {
                    Phase::Failed
                };
                job.detail = format!("{error:#}");
                save(dir, &job)?;
            }
        }
        sleep(Duration::from_millis(300));
    }
}
