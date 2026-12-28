//! Durable development jobs. SSH is only the request/receipt channel.
//! The local journal and immutable remote request share a digest.
#[path = "jobs_extra.rs"]
mod extra;
use crate::{
    attest, branches, checks,
    environment::{self, Host},
    eval,
    inputs::{self, Manifest, Scope},
    lock, storage,
    transport::{self, Packet},
    Project,
};
use anyhow::{bail, ensure, Context, Result};
use extra::Issue;
pub(crate) use extra::{bench, crosscheck, dry_run};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum Task {
    Build {
        unit: bool,
    },
    Eval {
        sandbox: String,
    },
    Validate {
        files: Vec<String>,
    },
    Capture {
        input: String,
        output: String,
        command: String,
        expect_exit: i32,
        once: bool,
        #[serde(default)]
        replayable: bool,
    },
    Bench {
        only: Vec<String>,
        repeat: Option<usize>,
        skip_baselines: bool,
    },
    Crosscheck {
        seed: u64,
        count: Option<usize>,
        only: Vec<String>,
        sandbox: String,
        minimize: bool,
    },
    DryRun {
        only: Vec<String>,
        seed: u64,
        samples: usize,
    },
}
impl Task {
    fn scope(&self) -> Scope {
        match self {
            Self::Build { unit: false } => Scope::Build,
            Self::Build { unit: true } => Scope::Test,
            Self::Eval { .. } => Scope::Eval,
            Self::Validate { files } => Scope::Validate(files.clone()),
            Self::Capture { input, .. } => Scope::Capture(input.clone()),
            Self::Bench { .. } => Scope::Bench,
            Self::Crosscheck { .. } => Scope::Crosscheck,
            Self::DryRun { .. } => Scope::DryRun,
        }
    }
    fn key(&self) -> String {
        match self {
            Self::Capture { output, .. } => format!("capture-{output}"),
            Self::Validate { files } => format!(
                "validate-{}",
                &lock::hash_bytes(files.join("\n").as_bytes())[..12]
            ),
            other => format!("{:?}", other.scope()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    project: String,
    task: Task,
    host: Host,
    files: Manifest,
    archive: String,
    skip: BTreeSet<String>,
    baseline: String,
    language: String,
}

impl Request {
    fn digest(&self) -> Result<String> {
        Ok(lock::hash_bytes(&serde_json::to_vec(self)?))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Sending,
    Queued,
    Running,
    Failed,
    Cancelled,
    Completed,
    Unknown,
    Stale,
}

impl Phase {
    fn terminal(self) -> bool {
        matches!(
            self,
            Self::Failed | Self::Cancelled | Self::Completed | Self::Stale
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub id: String,
    pub request: String,
    pub phase: Phase,
    pub target: String,
    pub operation: String,
    pub updated: String,
    pub detail: String,
    pub result: Value,
    #[serde(default)]
    pub artifacts: Manifest,
    #[serde(default)]
    pub duration_ms: u64,
}
impl Status {
    fn new(req: &Request, phase: Phase) -> Result<Self> {
        Ok(Self {
            id: req.id.clone(),
            request: req.digest()?,
            phase,
            target: req.host.ssh.clone(),
            operation: req.task.key(),
            updated: attest::now(),
            detail: String::new(),
            result: Value::Null,
            artifacts: Manifest::new(),
            duration_ms: 0,
        })
    }
    fn save(&self, dir: &Path) -> Result<()> {
        storage::atomic(&dir.join("status.json"), &serde_json::to_vec(self)?)
    }
    fn read(dir: &Path) -> Result<Self> {
        Ok(serde_json::from_slice(&fs::read(dir.join("status.json"))?)?)
    }
    fn set(&mut self, phase: Phase, detail: impl Into<String>) {
        self.phase = phase;
        self.detail = detail.into();
        self.updated = attest::now();
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BuildResult {
    pub success: bool,
    pub exit: Option<i32>,
    pub step: String,
    pub stdout: String,
    pub stderr: String,
    pub platform: String,
    pub compiler: String,
}

fn read_log(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(size.saturating_sub(1024 * 1024)));
    let mut bytes = Vec::new();
    let _ = file.take(1024 * 1024).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

fn run_build(project: &Project, unit: bool) -> Result<BuildResult> {
    let spec = checks::candidate(&project.root)?;
    let script = if unit { spec.unit } else { spec.build };
    let step = if unit { "test" } else { "build" };
    ensure!(!script.trim().is_empty(), "no {step} command declared");
    let parent = project.root.parent().context("missing work directory")?;
    let out = parent.join("stdout.log");
    let err = parent.join("stderr.log");
    let mut command = crate::shell_command();
    if !unit || spec.unit_fixtures.is_empty() || !cfg!(target_os = "linux") {
        command.args(["-c", &script]);
    } else {
        let policy = crate::sandbox::Policy {
            read_only: vec![project.path("tests/fixtures")],
            network: true,
            ..Default::default()
        };
        command = crate::sandbox::command(crate::sandbox::detect("bwrap")?, &policy, &script);
    }
    let status = command
        .current_dir(&project.root)
        .env("CARGO_TERM_COLOR", "never")
        .env_remove("CARGO_TARGET_DIR")
        .stdin(Stdio::null())
        .stdout(File::create(&out)?)
        .stderr(File::create(&err)?)
        .status()
        .with_context(|| format!("cannot start {step}: {script}"))?;
    let compiler = crate::background_command("rustc")
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().into())
        .unwrap_or_default();
    let map =
        |path: &Path| read_log(path).replace(&project.root.to_string_lossy().to_string(), ".");
    Ok(BuildResult {
        success: status.success(),
        exit: status.code(),
        step: step.into(),
        stdout: map(&out),
        stderr: map(&err),
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        compiler,
    })
}

fn file_lock(path: &Path) -> Result<File> {
    Ok(fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

pub fn new_id() -> Result<String> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id)?;
    Ok(id.iter().map(|b| format!("{b:02x}")).collect())
}
pub(crate) fn check_id(id: &str) -> Result<()> {
    ensure!(
        (8..=64).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "invalid job id"
    );
    Ok(())
}

fn journal(project: &Project) -> Result<PathBuf> {
    let identity = lock::hash_bytes(
        fs::canonicalize(&project.root)?
            .to_string_lossy()
            .as_bytes(),
    );
    Ok(attest::config_dir().join("jobs").join(identity))
}

#[derive(Serialize, Deserialize)]
struct Local {
    request: Request,
    peer: Option<PathBuf>,
}

fn load(project: &Project, id: &str) -> Result<(PathBuf, Local)> {
    check_id(id)?;
    let dir = journal(project)?.join(id);
    let value: Local = serde_json::from_slice(
        &fs::read(dir.join("request.json")).with_context(|| format!("no such job {id}"))?,
    )?;
    ensure!(value.request.id == id, "mismatched job journal");
    Ok((dir, value))
}

fn snapshot(
    project: &Project,
    peer: Option<&Path>,
    task: &Task,
    id: &str,
    host: &Host,
) -> Result<(Request, Vec<u8>)> {
    let route = environment::route(&project.root)?;
    ensure!(
        route.development()? == Some(host),
        "execution target changed"
    );
    lock::require_intact(project)?;
    let selection = inputs::selection(project, &task.scope())?;
    ensure!(
        selection.problems.is_empty(),
        "{}",
        selection.problems.join("\n")
    );
    route.require("development", host, selection.files.iter())?;
    let mut skip = branches::not_due(project);
    let mut groups = vec![(project, &selection.files, "main/")];
    let second;
    let peer_pick;
    if let Some(path) = peer {
        second = Project {
            root: path.canonicalize()?,
        };
        lock::require_intact(&second)?;
        if second.path(crate::project::GUARD).exists() {
            ensure!(
                attest::contract_hash(project)? == attest::contract_hash(&second)?,
                "peer contract differs from the main project"
            );
        }
        let peer_route = environment::route(&second.root)?;
        ensure!(
            peer_route.development()? == Some(host),
            "authorize peer for the same build host"
        );
        peer_pick = inputs::selection(&second, &Scope::Test)?;
        ensure!(
            peer_pick.problems.is_empty(),
            "{}",
            peer_pick.problems.join("\n")
        );
        peer_route.require("development", host, peer_pick.files.iter())?;
        skip.extend(branches::not_due(&second));
        groups.push((&second, &peer_pick.files, "peer/"));
    }
    let archive = inputs::archive(&groups)?;
    let home = branches::home(project);
    let baseline = lock::hash_bytes(&serde_json::to_vec(&(
        inputs::public_lock(project)?,
        inputs::public_lock(&home)?,
        if home.root != project.root {
            attest::candidate_hash(&home.root, &checks::candidate(&home.root)?.sources)?
        } else {
            String::new()
        },
    ))?);
    let request = Request {
        id: id.to_owned(),
        project: route.project,
        task: task.clone(),
        host: host.clone(),
        files: archive.files,
        archive: lock::hash_bytes(&archive.bytes),
        skip,
        baseline,
        language: if crate::lang::is_zh() { "zh" } else { "en" }.into(),
    };
    Ok((request, archive.bytes))
}

fn latest(folder: &Path, req: &Request) -> PathBuf {
    folder.join(format!(
        ".latest-{}",
        lock::hash_bytes(req.task.key().as_bytes())
    ))
}

fn fresh(project: &Project, local: &Local) -> Result<()> {
    let req = &local.request;
    ensure!(
        fs::read_to_string(latest(&journal(project)?, req))? == req.id,
        "a newer {} job exists",
        req.task.key()
    );
    let (mut now, _) = snapshot(
        project,
        local.peer.as_deref(),
        &req.task,
        &req.id,
        &req.host,
    )?;
    now.language.clone_from(&req.language);
    ensure!(
        now.digest()? == req.digest()?,
        "the checkout, evidence or check scope changed during the job"
    );
    Ok(())
}

pub fn list(project: &Project) -> Result<Vec<Status>> {
    let folder = journal(project)?;
    if !folder.try_exists()? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for item in fs::read_dir(folder)? {
        let path = item?.path();
        if path.is_dir() && path.join("status.json").is_file() {
            out.push(Status::read(&path)?)
        }
    }
    out.sort_by(|a, b| b.updated.cmp(&a.updated));
    Ok(out)
}

fn receive(project: &Project, dir: &Path, local: &Local, reply: Result<Packet>) -> Result<Status> {
    let req = &local.request;
    let guard = file_lock(&dir.join("receive.lock"))?;
    guard.lock()?;
    let previous = Status::read(dir)?;
    if previous.phase.terminal() {
        return Ok(previous);
    }
    let mut status = match reply {
        Ok(reply) => {
            let mut state: Status = serde_json::from_value(reply.header.data)?;
            ensure!(
                state.id == req.id && state.request == req.digest()?,
                "result for another job"
            );
            if state.phase == Phase::Completed {
                if !state.artifacts.is_empty() {
                    let tmp = storage::Scratch::new(dir)?;
                    inputs::extract(&reply.bytes, &tmp.0, Some(&state.artifacts))?;
                    storage::atomic(&dir.join("artifacts.tar"), &reply.bytes)?;
                } else {
                    ensure!(reply.bytes.is_empty(), "unexpected worker artifacts");
                }
                if let Err(e) = fresh(project, local) {
                    state.set(Phase::Stale, format!("{e:#}"));
                }
            }
            state
        }
        Err(e) => {
            let mut state = previous;
            state.set(Phase::Unknown, format!("{e:#}"));
            state
        }
    };
    status.updated = attest::now();
    status.save(dir)?;
    Ok(status)
}

pub fn query(project: &Project, id: &str, cancel: bool) -> Result<Status> {
    let (dir, local) = load(project, id)?;
    let status = Status::read(&dir)?;
    if status.phase.terminal() {
        if status.phase == Phase::Completed {
            if let Err(e) = fresh(project, &local) {
                let mut old = status;
                old.set(Phase::Stale, format!("{e:#}"));
                old.save(&dir)?;
                return Ok(old);
            }
        }
        return Ok(status);
    }
    let req = &local.request;
    let route = environment::route(&project.root)?;
    ensure!(
        route.development()? == Some(&req.host),
        "restore the original execution target to query this job"
    );
    let request = Packet::new(
        if cancel { "cancel" } else { "status" },
        json!({"id":id,"digest":req.digest()?}),
        Vec::new(),
    )?;
    receive(project, &dir, &local, transport::call(&req.host, request))
}

pub fn wait(project: &Project, id: &str) -> Result<Status> {
    let start = Instant::now();
    let mut pause = Duration::from_millis(120);
    let max = load(project, id)?.1.request.host.timeout_secs + 120;
    loop {
        let state = query(project, id, false)?;
        if state.phase.terminal()
            || state.phase == Phase::Unknown
            || start.elapsed().as_secs() >= max
        {
            return Ok(state);
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_secs(2));
    }
}

fn send(
    project: &Project,
    task: Task,
    peer: Option<&Path>,
    id: Option<&str>,
    detach: bool,
) -> Result<Status> {
    let route = environment::route(&project.root)?;
    let host = route.development()?.context("missing SSH execution host")?;
    let id = id.map(str::to_owned).map_or_else(new_id, Ok)?;
    check_id(&id)?;
    let folder = journal(project)?;
    storage::private_dir(&folder)?;
    let (request, bytes) = snapshot(project, peer, &task, &id, host)?;
    let dir = folder.join(&id);
    let guard = file_lock(&folder.join("journal.lock"))?;
    guard.lock()?;
    let local = Local {
        request,
        peer: peer.map(fs::canonicalize).transpose()?,
    };
    if dir.try_exists()? {
        ensure!(
            load(project, &id)?.1.request.digest()? == local.request.digest()?,
            "same job id, different request"
        );
        drop(guard);
        let current = query(project, &id, false)?;
        if current.phase != Phase::Unknown || !current.detail.contains("job not received") {
            return if detach || current.phase.terminal() || current.phase == Phase::Unknown {
                Ok(current)
            } else {
                wait(project, &id)
            };
        }
    } else {
        let tmp = storage::Scratch::new(&folder)?;
        storage::atomic(&tmp.0.join("request.json"), &serde_json::to_vec(&local)?)?;
        Status::new(&local.request, Phase::Sending)?.save(&tmp.0)?;
        fs::rename(&tmp.0, &dir)?;
        storage::atomic(&latest(&folder, &local.request), id.as_bytes())?;
        drop(guard);
    }
    eprintln!("VeriPort {} · {} · {id}", task.key(), host.ssh);
    let reply = transport::call(host, Packet::new("enqueue", &local.request, bytes)?);
    let state = receive(project, &dir, &local, reply)?;
    if detach || state.phase.terminal() || state.phase == Phase::Unknown {
        return Ok(state);
    }
    wait(project, &id)
}

impl Status {
    pub fn verified(&self) -> Result<()> {
        ensure!(
            self.phase == Phase::Completed,
            "{} {:?}: {}. veriport jobs status {}",
            self.id,
            self.phase,
            self.detail,
            self.id
        );
        Ok(())
    }
}

pub fn build(project: &Project, unit: bool, id: Option<&str>, detach: bool) -> Result<Status> {
    let task = Task::Build { unit };
    let route = environment::route(&project.root)?;
    if route.development()?.is_some() {
        return send(project, task, None, id, detach);
    }
    ensure!(
        !detach && id.is_none(),
        "--detach and --id require a remote execution profile"
    );
    lock::require_intact(project)?;
    let pick = inputs::selection(project, &task.scope())?;
    ensure!(pick.problems.is_empty(), "{}", pick.problems.join("\n"));
    let archive = inputs::archive(&[(project, &pick.files, "")])?;
    let work = storage::Scratch::new(&std::env::temp_dir())?;
    let clean = Project {
        root: work.0.join("source"),
    };
    inputs::extract(&archive.bytes, &clean.root, Some(&archive.files))?;
    let result = run_build(&clean, unit)?;
    let digest = lock::hash_bytes(&archive.bytes);
    let again = inputs::selection(project, &task.scope())?;
    ensure!(
        lock::hash_bytes(&inputs::archive(&[(project, &again.files, "")])?.bytes) == digest,
        "build inputs changed"
    );
    Ok(Status {
        id: new_id()?,
        request: digest,
        phase: Phase::Completed,
        target: "local".into(),
        operation: task.key(),
        updated: attest::now(),
        detail: String::new(),
        result: serde_json::to_value(result)?,
        artifacts: Manifest::new(),
        duration_ms: 0,
    })
}

fn server_dir(id: &str) -> Result<PathBuf> {
    check_id(id)?;
    Ok(environment::root("default")?.join("jobs").join(id))
}

fn server_request(dir: &Path) -> Result<Request> {
    Ok(serde_json::from_slice(&fs::read(
        dir.join("request.json"),
    )?)?)
}

fn server_cmd(id: &str, kind: &str) -> Result<Command> {
    let mut cmd = crate::background_command(std::env::current_exe()?);
    cmd.args(["worker-process", kind, id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

fn launch_manager(id: &str) -> Result<()> {
    let mut cmd = server_cmd(id, "manage")?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and does not access parent memory.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let _child = cmd.spawn()?;
    Ok(())
}

fn ceiling(name: &str, default: u64) -> u64 {
    std::env::var(format!("VERIPORT_WORKER_{name}"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

pub(crate) fn handle(packet: Packet) -> Result<Packet> {
    ensure!(
        cfg!(target_os = "linux"),
        "development worker requires Linux"
    );
    ensure!(
        std::env::var("VERIPORT_SERVICE").unwrap_or_else(|_| "development".into()) == "development",
        "this account does not accept development jobs"
    );
    let action = &packet.header.action;
    let data = packet.header.data;
    let id = data["id"].as_str().context("missing job id")?;
    let dir = server_dir(id)?;
    let parent = dir.parent().context("worker directory")?;
    storage::private_dir(parent)?;
    let lock = file_lock(&parent.join("queue.lock"))?;
    lock.lock()?;
    let digest = if action == "enqueue" {
        let req: Request = serde_json::from_value(data.clone())?;
        req.host.validate()?;
        environment::root(&req.host.workdir)?;
        ensure!(
            req.host.platform == "linux"
                || req.host.platform == format!("linux-{}", std::env::consts::ARCH),
            "worker platform mismatch"
        );
        ensure!(
            packet.header.digest == req.archive,
            "request/attachment mismatch"
        );
        ensure!(
            req.host.parallel as u64 <= ceiling("PARALLEL", 4)
                && req.host.timeout_secs <= ceiling("TIMEOUT", 7200)
                && req.host.memory_mb <= ceiling("MEMORY_MB", 16384)
                && req.host.disk_mb <= ceiling("DISK_MB", 8192)
                && req.host.cpus as u64 <= ceiling("CPUS", 8),
            "requested limits exceed worker policy"
        );
        for rel in req.files.keys() {
            inputs::public(
                rel.strip_prefix("main/")
                    .or_else(|| rel.strip_prefix("peer/"))
                    .context("unexpected workspace")?,
            )?;
        }
        if !dir.try_exists()? {
            let tmp = storage::Scratch::new(parent)?;
            storage::atomic(&tmp.0.join("request.json"), &serde_json::to_vec(&req)?)?;
            storage::atomic(&tmp.0.join("source.tar"), &packet.bytes)?;
            Status::new(&req, Phase::Queued)?.save(&tmp.0)?;
            fs::rename(&tmp.0, &dir)?;
        }
        req.digest()?
    } else {
        ensure!(
            matches!(action.as_str(), "status" | "cancel"),
            "unsupported operation"
        );
        data["digest"]
            .as_str()
            .context("missing job digest")?
            .to_string()
    };
    ensure!(dir.is_dir(), "job not received");
    let mut state = Status::read(&dir)?;
    ensure!(
        state.id == id && state.request == digest,
        "same job id, different request"
    );
    if !state.phase.terminal() {
        if action == "cancel" {
            storage::atomic(&dir.join("cancel"), b"requested")?;
        }
        let manager = file_lock(&dir.join("manager.lock"))?;
        if manager.try_lock().is_ok() {
            if state.phase == Phase::Queued {
                // A crashed launcher may be replaced, but only before execution.
                drop(manager);
                launch_manager(id)?;
            } else if state.phase == Phase::Running {
                state.set(
                    Phase::Failed,
                    "worker interrupted after start, inspect logs before an explicit new attempt",
                );
                state.save(&dir)?;
            }
        }
    }
    drop(lock);
    let bytes = if state.phase == Phase::Completed && !state.artifacts.is_empty() {
        fs::read(dir.join("artifacts.tar"))?
    } else {
        Vec::new()
    };
    Packet::new("ok", state, bytes)
}

fn slot(parent: &Path, req: &Request) -> Result<Option<(File, File)>> {
    let perf = file_lock(&parent.join("performance.lock"))?;
    let mode = if matches!(req.task, Task::Bench { .. }) {
        perf.try_lock()
    } else {
        perf.try_lock_shared()
    };
    if mode.is_err() {
        return Ok(None);
    }
    for i in 0..req.host.parallel {
        let file = file_lock(&parent.join(format!("slot-{i}")))?;
        if file.try_lock().is_ok() {
            return Ok(Some((perf, file)));
        }
    }
    Ok(None)
}

fn usage(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            if entry.file_type().is_ok_and(|k| k.is_dir()) {
                usage(&entry.path())
            } else {
                entry.metadata().map(|m| m.len()).unwrap_or_default()
            }
        })
        .fold(0, u64::saturating_add)
}

#[cfg(target_os = "linux")]
fn limit(cmd: &mut Command, host: &Host) {
    use std::os::unix::process::CommandExt;
    let mem = host.memory_mb * 1024 * 1024;
    let disk = host.disk_mb * 1024 * 1024;
    let cpu = host.cpus;
    let seconds = host.timeout_secs * cpu as u64 + 5;
    cmd.process_group(0);
    // SAFETY: these syscalls operate only on the new Linux child. The limit
    // values are copied before fork. Do not allocate or take locks in pre_exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            for (resource, amount) in [
                (libc::RLIMIT_AS, mem),
                (libc::RLIMIT_FSIZE, disk),
                (libc::RLIMIT_CPU, seconds),
            ] {
                let limit = libc::rlimit {
                    rlim_cur: amount as _,
                    rlim_max: amount as _,
                };
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            let mut cpuset: libc::cpu_set_t = std::mem::zeroed();
            let size = std::mem::size_of::<libc::cpu_set_t>();
            if libc::sched_getaffinity(0, size, &mut cpuset) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut n = 0;
            for i in 0..libc::CPU_SETSIZE as usize {
                if libc::CPU_ISSET(i, &cpuset) {
                    n += 1;
                    if n > cpu {
                        libc::CPU_CLR(i, &mut cpuset)
                    }
                }
            }
            if libc::sched_setaffinity(0, size, &cpuset) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}
#[cfg(not(target_os = "linux"))]
fn limit(_: &mut Command, _: &Host) {}

pub(crate) fn stop(child: &mut std::process::Child) {
    #[cfg(target_os = "linux")]
    // SAFETY: process_group(0) created a private group led by this child.
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn manage(dir: &Path, req: &Request, state: &mut Status) -> Result<()> {
    let start = Instant::now();
    let parent = dir.parent().context("worker parent")?;
    let _slot = loop {
        if dir.join("cancel").exists() {
            state.set(Phase::Cancelled, "cancelled before dispatch");
            return Ok(());
        }
        ensure!(
            start.elapsed().as_secs() < req.host.timeout_secs,
            "queue timeout"
        );
        if let Some(found) = slot(parent, req)? {
            break found;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    state.set(Phase::Running, "");
    state.save(dir)?;
    let mut cmd = match std::env::var("VERIPORT_WORKER_SANDBOX").as_deref() {
        Ok("required") => {
            crate::isolation::probe()?;
            crate::isolation::development(dir, &req.id, &req.language, req.host.cpus)?
        }
        Err(_) | Ok("none") => server_cmd(&req.id, "execute")?,
        Ok(other) => bail!("unknown worker sandbox policy {other}"),
    };
    let output = File::create(dir.join("worker.log"))?;
    cmd.stdout(output.try_clone()?)
        .stderr(output)
        .current_dir(dir)
        .env("VERIPORT_LANG", &req.language)
        .env_remove("CARGO_TARGET_DIR")
        .env("CARGO_BUILD_JOBS", req.host.cpus.to_string());
    limit(&mut cmd, &req.host);
    let mut child = cmd.spawn()?;
    let mut check_space = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if dir.join("cancel").exists() {
            stop(&mut child);
            state.set(Phase::Cancelled, "cancelled by user");
            return Ok(());
        }
        if start.elapsed().as_secs() >= req.host.timeout_secs {
            stop(&mut child);
            bail!("worker timed out after {} s", req.host.timeout_secs)
        }
        if check_space.elapsed().as_millis() > 500 {
            if usage(dir) > req.host.disk_mb * 1024 * 1024 {
                stop(&mut child);
                bail!("worker disk quota exceeded")
            }
            check_space = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(75));
    };
    ensure!(
        status.success(),
        "{}: {}",
        status,
        read_log(&dir.join("worker.log"))
    );
    ensure!(
        usage(dir) <= req.host.disk_mb * 1024 * 1024,
        "worker disk quota exceeded"
    );
    let (result, artifacts): (Value, Manifest) =
        serde_json::from_slice(&fs::read(dir.join("result.json"))?)?;
    state.result = result;
    state.artifacts = artifacts;
    state.set(Phase::Completed, "");
    Ok(())
}

pub fn process(kind: &str, id: &str) -> Result<()> {
    ensure!(cfg!(target_os = "linux"), "Linux worker only");
    let dir = server_dir(id)?;
    let req = server_request(&dir)?;
    let mut state = Status::read(&dir)?;
    ensure!(
        req.id == id && req.digest()? == state.request,
        "corrupt worker request"
    );
    match kind {
        "manage" => {
            let manager = file_lock(&dir.join("manager.lock"))?;
            if manager.try_lock().is_err() {
                return Ok(());
            }
            state = Status::read(&dir)?;
            if state.phase != Phase::Queued {
                return Ok(());
            }
            let start = Instant::now();
            if let Err(e) = manage(&dir, &req, &mut state) {
                state.set(Phase::Failed, format!("{e:#}"))
            }
            let queue = file_lock(&dir.parent().context("worker parent")?.join("queue.lock"))?;
            queue.lock()?;
            if dir.join("cancel").exists() {
                state.set(Phase::Cancelled, "cancellation acknowledged");
                state.result = Value::Null;
                state.artifacts.clear();
            }
            state.duration_ms = start.elapsed().as_millis() as u64;
            state.save(&dir)
        }
        "execute" => {
            ensure!(state.phase == Phase::Running, "job not running");
            let guard = file_lock(&dir.join("execute.lock"))?;
            guard.try_lock().context("duplicate worker process")?;
            ensure!(!dir.join("started").try_exists()?, "job already started");
            storage::atomic(&dir.join("started"), b"1")?;
            let archive = fs::read(dir.join("source.tar"))?;
            ensure!(
                lock::hash_bytes(&archive) == req.archive,
                "corrupt working snapshot"
            );
            let stage = storage::Scratch::new(&dir)?;
            inputs::extract(&archive, &stage.0, Some(&req.files))?;
            let project = Project {
                root: stage.0.join("main"),
            };
            let (data, outputs) = perform(&req, &project, &stage.0)?;
            if !outputs.files.is_empty() {
                storage::atomic(&dir.join("artifacts.tar"), &outputs.bytes)?;
            }
            storage::atomic(
                &dir.join("result.json"),
                &serde_json::to_vec(&(data, outputs.files))?,
            )
        }
        _ => bail!("unknown worker command"),
    }
}

fn perform(req: &Request, project: &Project, work: &Path) -> Result<(Value, inputs::Archive)> {
    let mut outputs = inputs::Archive::default();
    let result = match &req.task {
        Task::Validate { .. } => serde_json::to_value(eval::validation::on_worker(project)?)?,
        Task::Build { unit } => serde_json::to_value(run_build(project, *unit)?)?,
        Task::Eval { sandbox } => {
            lock::require_intact(project)?;
            let spec = checks::candidate(&project.root)?;
            let candidate = attest::candidate_hash(&project.root, &spec.sources)?;
            let outcome = eval::run(&eval::EvalOptions {
                evidence: project.root.clone(),
                candidate: project.root.clone(),
                include_holdout: false,
                sandbox: sandbox.clone(),
                keep_work: false,
                skip: req.skip.clone(),
            })?;
            json!({"candidate":candidate,"outcome":outcome,"host":attest::hostname(),"evaluated_at":attest::now(),
                "platform":format!("{}-{}",std::env::consts::OS,std::env::consts::ARCH)})
        }
        Task::Capture {
            input,
            command,
            expect_exit,
            once,
            replayable,
            ..
        } => {
            ensure!(
                input.starts_with("tests/fixtures/"),
                "invalid capture input"
            );
            let source = storage::check_path(&project.root, input)?;
            let output = work.join("capture");
            storage::private_dir(&output)?;
            let run = eval::capture_into(
                &project.root,
                &source,
                &output,
                command,
                *expect_exit,
                *once,
                *replayable,
            )?;
            let paths = inputs::tree(work, "capture")?
                .into_iter()
                .map(|s| s["capture/".len()..].to_owned())
                .collect();
            outputs = inputs::archive(&[(&Project { root: output }, &paths, "")])?;
            serde_json::to_value(run)?
        }
        Task::DryRun {
            only,
            seed,
            samples,
        } => serde_json::to_value(crate::crosscheck::dry_run_here(
            &project.root,
            only,
            *seed,
            *samples,
        )?)?,
        Task::Bench {
            only,
            repeat,
            skip_baselines,
        } => serde_json::to_value(crate::bench::run_here(crate::bench::Options {
            root: &project.root,
            only,
            repeat: *repeat,
            skip_baselines: *skip_baselines,
            keep_work: false,
            progress: &mut |_| {},
        })?)?,
        Task::Crosscheck {
            seed,
            count,
            only,
            sandbox,
            minimize,
        } => {
            let peer = work.join("peer");
            let record = crate::crosscheck::run_here(
                crate::crosscheck::Options {
                    root: project.root.clone(),
                    peer: peer.is_dir().then_some(peer),
                    seed: *seed,
                    count: *count,
                    only: only.clone(),
                    sandbox: sandbox.clone(),
                    minimize: *minimize,
                    keep_work: false,
                    progress: &mut |_| {},
                },
                Some(req.skip.clone()),
            )?;
            let mut paths = BTreeSet::new();
            let mut issues = Vec::new();
            for item in crate::findings::load_all(project)? {
                if item.source.starts_with("crosscheck:") {
                    paths.extend(inputs::tree(&project.root, &item.repro)?);
                    let note = fs::read_to_string(&item.path)?;
                    let detail = note
                        .split_once("## Symptom\n")
                        .or_else(|| note.split_once("## 现象\n"))
                        .map(|(_, body)| body.split("\n## ").next().unwrap_or_default().to_string())
                        .unwrap_or_default();
                    issues.push(Issue {
                        source: item.source,
                        title: item.title,
                        milestone: item.milestone,
                        affected: item.affected,
                        total: item.total,
                        dataset: item.dataset,
                        repro: item.repro,
                        detail,
                    });
                }
            }
            outputs = inputs::archive(&[(project, &paths, "")])?;
            serde_json::to_value((record, issues))?
        }
    };
    Ok((result, outputs))
}

pub(crate) fn validate(project: &Project, files: Vec<String>) -> Result<eval::validation::Audit> {
    let state = send(project, Task::Validate { files }, None, None, false)?;
    state.verified()?;
    Ok(serde_json::from_value(state.result)?)
}

pub(crate) fn development_eval(project: &Project, sandbox: &str) -> Result<attest::Attestation> {
    let status = send(
        project,
        Task::Eval {
            sandbox: sandbox.into(),
        },
        None,
        None,
        false,
    )?;
    status.verified()?;
    let data = status.result;
    let candidate =
        attest::candidate_hash(&project.root, &checks::candidate(&project.root)?.sources)?;
    ensure!(
        data["candidate"] == candidate,
        "candidate fingerprint mismatch"
    );
    let outcome: eval::EvalOutcome = serde_json::from_value(data["outcome"].clone())?;
    let mut snapshot =
        crate::proof::snapshot(project, &project.root, &branches::not_due(project), false)?;
    snapshot.platform = data["platform"]
        .as_str()
        .context("missing worker platform")?
        .into();
    let body = attest::Body {
        version: 2,
        snapshot,
        candidate,
        contract: attest::contract_hash(project)?,
        evaluated_at: data["evaluated_at"]
            .as_str()
            .context("missing job timestamp")?
            .into(),
        environment: attest::Environment {
            host: data["host"]
                .as_str()
                .context("missing execution host")?
                .into(),
            sandbox: outcome.sandbox.clone(),
            submitted: false,
            remote: true,
        },
        evidence_intact: true,
        evidence_sealed: lock::load(project)?.evidence.len(),
        outcome,
    };
    attest::sign(&body, None)
}

pub(crate) fn capture(
    project: &Project,
    input: &str,
    out: &str,
    command: &str,
    expect_exit: i32,
    once: bool,
    replayable: bool,
) -> Result<eval::ReferenceRun> {
    ensure!(
        storage::relative(out)?.starts_with("tests/oracle/"),
        "remote captures belong under tests/oracle/"
    );
    eval::capture_to(&project.root, out, |staging| {
        let status = send(
            project,
            Task::Capture {
                input: input.into(),
                output: out.into(),
                command: command.into(),
                expect_exit,
                once,
                replayable,
            },
            None,
            None,
            false,
        )?;
        status.verified()?;
        let (dir, _) = load(project, &status.id)?;
        inputs::extract(
            &fs::read(dir.join("artifacts.tar"))?,
            staging,
            Some(&status.artifacts),
        )?;
        let run: eval::ReferenceRun =
            serde_json::from_slice(&fs::read(staging.join(crate::steady::RUN_FILE))?)?;
        ensure!(
            serde_json::to_value(&run)? == status.result
                && run.command == command
                && run.exit_code == Some(expect_exit)
                && run.runs == if once { 1 } else { 2 },
            "incorrect capture metadata"
        );
        Ok(run)
    })
}
