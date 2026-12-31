//! An SSH client for a single server-owned scheduling workspace.
//! Clients can request operations and source transfers, never a shell command,
//! an arbitrary project directory or a path to an administrative socket.
mod copies;
mod queue;
use crate::{
    environment::{self, Host},
    inputs::Manifest,
    storage,
    transport::{self, Packet},
    Project,
};
use anyhow::{bail, ensure, Context, Result};
pub(crate) use copies::selection;
pub use copies::{checkout, push, workcopy, WorkingCopy};
pub use queue::{Job, Phase, Step};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    workdir: String,
    action: Action,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", deny_unknown_fields)]
enum Action {
    Connect,
    List,
    Status {
        id: String,
    },
    Cancel {
        id: String,
    },
    Schedule {
        id: String,
        steps: Vec<Step>,
        question: Option<String>,
        base: Option<String>,
        milestone: Option<String>,
    },
    Checkout {
        milestone: Option<String>,
    },
    Push {
        base: String,
        milestone: Option<String>,
        files: Manifest,
        delete: bool,
    },
}

fn destination(root: &Path) -> Result<Host> {
    environment::route(root)?
        .scheduler
        .context("select a hosted profile for this directory")
}
fn remote(host: &Host, action: Action, bytes: Vec<u8>) -> Result<Packet> {
    transport::call(
        host,
        Packet::new(
            "hosted",
            Request {
                workdir: host.workdir.clone(),
                action,
            },
            bytes,
        )?,
    )
}

pub fn schedule(
    root: &Path,
    id: &str,
    steps: Vec<Step>,
    question: Option<String>,
    milestone: Option<String>,
) -> Result<Job> {
    let copy = workcopy(root)?;
    let base = if let Some(copy) = copy {
        ensure!(
            copy.milestone == milestone,
            "choose the checked out milestone"
        );
        ensure!(
            copies::unchanged(root, &copy)?,
            "push your local changes before scheduling"
        );
        Some(copy.base)
    } else {
        None
    };
    let reply = remote(
        &destination(root)?,
        Action::Schedule {
            id: id.to_owned(),
            steps,
            question,
            base,
            milestone,
        },
        Vec::new(),
    )?;
    Ok(serde_json::from_value(reply.header.data)?)
}

pub fn status(root: &Path, id: &str, cancel: bool) -> Result<Job> {
    let id = id.to_owned();
    let action = if cancel {
        Action::Cancel { id }
    } else {
        Action::Status { id }
    };
    Ok(serde_json::from_value(
        remote(&destination(root)?, action, Vec::new())?.header.data,
    )?)
}

pub fn list(root: &Path) -> Result<Vec<Job>> {
    Ok(serde_json::from_value(
        remote(&destination(root)?, Action::List, Vec::new())?
            .header
            .data,
    )?)
}

/// Closing a tunnel never sends cancellation to the service.
pub struct Tunnel {
    child: Child,
    pub link: String,
}
impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Tunnel {
    pub fn connected(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    pub fn wait(&mut self) -> Result<()> {
        let result = self.child.wait()?;
        ensure!(
            result.success(),
            "SSH connection ended ({result}). Server-side jobs keep their IDs."
        );
        Ok(())
    }
}

pub fn connect(root: &Path) -> Result<Tunnel> {
    let host = destination(root)?;
    let result = remote(&host, Action::Connect, Vec::new())?;
    let link = result
        .header
        .data
        .as_str()
        .context("invalid scheduler link")?;
    let (_, endpoint) = link.split_once("://").context("missing scheme")?;
    let (target, code) = endpoint
        .split_once("/#")
        .context("invalid scheduler link")?;
    let (addr, port) = target.split_once(':').context("missing port")?;
    let port = port.parse::<u16>()?;
    ensure!(
        matches!(addr, "127.0.0.1" | "localhost")
            && port > 0
            && code.len() == 32
            && code.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid scheduler endpoint"
    );
    let local = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
    let mut command = transport::ssh(&host.ssh)?;
    let forward = format!("127.0.0.1:{local}:127.0.0.1:{port}");
    command
        .args([
            "-N",
            "-oExitOnForwardFailure=yes",
            "-L",
            &forward,
            "--",
            &host.ssh,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut tunnel = Tunnel {
        child: command.spawn()?,
        link: format!("http://127.0.0.1:{local}/#{code}"),
    };
    let start = Instant::now();
    loop {
        if !tunnel.connected() {
            let mut error = String::new();
            if let Some(pipe) = tunnel.child.stderr.take() {
                let _ = pipe.take(4096).read_to_string(&mut error);
            }
            bail!("SSH tunnel failed: {error}")
        }
        ensure!(
            start.elapsed() < Duration::from_secs(15),
            "cannot open loopback tunnel"
        );
        if let Ok(mut client) =
            TcpStream::connect_timeout(&([127, 0, 0, 1], local).into(), Duration::from_millis(200))
        {
            client.set_read_timeout(Some(Duration::from_secs(3)))?;
            client.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")?;
            let mut first = [0; 12];
            if client.read_exact(&mut first).is_ok() && first.ends_with(b" 200") {
                return Ok(tunnel);
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

pub fn service_root() -> Result<PathBuf> {
    ensure!(
        cfg!(target_os = "linux")
            && std::env::var("VERIPORT_SERVICE").as_deref() == Ok("scheduler"),
        "expected a Linux scheduler service"
    );
    let root = environment::root("default")?.join("scheduler");
    storage::private_dir(&root)?;
    Ok(root)
}

pub fn workspace() -> Result<PathBuf> {
    let path = std::env::var_os("VERIPORT_SCHEDULER_PROJECT")
        .map(PathBuf::from)
        .unwrap_or(environment::root("default")?.join("project"));
    ensure!(
        path.is_absolute(),
        "configure an absolute scheduler project path"
    );
    storage::private_dir(&path)?;
    Ok(path.canonicalize()?)
}

pub(crate) fn project(milestone: Option<&str>) -> Result<Project> {
    copies::require_complete(&service_root()?)?;
    let base = workspace()?;
    ensure!(
        base.join(crate::project::GUARD).is_file(),
        "create the scheduler project or set VERIPORT_SCHEDULER_PROJECT first"
    );
    let home = Project { root: base };
    environment::require_scheduler(&home.root)?;
    storage::verify_owner(&home)?;
    crate::lock::require_intact(&home)?;
    let Some(id) = milestone else { return Ok(home) };
    let branches = crate::branches::load(&home)?;
    let branch = branches
        .get(id)
        .filter(|b| b.is_open())
        .context("milestone has no open worktree")?;
    let root = PathBuf::from(&branch.dir).canonicalize()?;
    let mark = crate::branches::mark(&root).context("missing worktree registration")?;
    ensure!(
        mark.milestone == id && fs::canonicalize(mark.of)? == home.root,
        "worktree registration mismatch"
    );
    let branch = Project { root };
    storage::verify_owner(&branch)?;
    crate::lock::require_intact(&branch)?;
    Ok(branch)
}

pub(crate) fn handle(packet: Packet) -> Result<Packet> {
    let req: Request = serde_json::from_value(packet.header.data)?;
    environment::root(&req.workdir)?;
    let dir = service_root()?;
    match req.action {
        Action::Checkout { milestone } => copies::export(&dir, milestone),
        Action::Push {
            base,
            milestone,
            files,
            delete,
        } => copies::import(&dir, &base, milestone, files, delete, &packet.bytes),
        action => {
            let link = wake(&dir, matches!(action, Action::Connect))?;
            match action {
                Action::Connect => Packet::ok(link),
                Action::List => Packet::ok(queue::list(&dir)?),
                Action::Status { id } => Packet::ok(queue::status(&dir, &id)?),
                Action::Cancel { id } => Packet::ok(queue::cancel(&dir, &id)?),
                Action::Schedule {
                    id,
                    steps,
                    question,
                    base,
                    milestone,
                } => Packet::ok(queue::enqueue(&dir, id, steps, question, base, milestone)?),
                _ => unreachable!(),
            }
        }
    }
}

/// Read the local queue without creating a workspace or waking a daemon.
pub(crate) fn audit_queue(p: &Project) -> Result<Option<(PathBuf, Vec<Job>)>> {
    if std::env::var("VERIPORT_SERVICE").as_deref() != Ok("scheduler") {
        return Ok(None);
    }
    let root = environment::root("default")?;
    let workspace = std::env::var_os("VERIPORT_SCHEDULER_PROJECT")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("project"));
    if workspace.canonicalize()? != p.root.canonicalize()? {
        return Ok(None);
    }
    let folder = storage::check_path(&root, "scheduler")?;
    copies::require_complete(&folder)?;
    let jobs = queue::list(&folder)?;
    Ok(Some((folder, jobs)))
}

pub fn server_jobs() -> Result<Vec<Job>> {
    queue::list(&service_root()?)
}
pub fn server_schedule(
    id: String,
    steps: Vec<Step>,
    question: Option<String>,
    milestone: Option<String>,
) -> Result<Job> {
    queue::enqueue(&service_root()?, id, steps, question, None, milestone)
}
pub fn server_status(id: &str, cancel: bool) -> Result<Job> {
    let root = service_root()?;
    if cancel {
        queue::cancel(&root, id)
    } else {
        queue::status(&root, id)
    }
}

fn guard(path: &Path) -> Result<fs::File> {
    guard_for(path, Duration::ZERO)
}

fn guard_for(path: &Path, wait: Duration) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < wait => {
                let remaining = wait.saturating_sub(start.elapsed());
                std::thread::sleep(Duration::from_millis(20).min(remaining));
            }
            Err(error) => return Err(error).context("the scheduler is busy"),
        }
    }
}

pub fn server_lease() -> Result<Option<fs::File>> {
    if std::env::var("VERIPORT_SERVICE").as_deref() != Ok("scheduler") {
        return Ok(None);
    }
    let root = service_root()?;
    let lease = guard(&root.join("writer.lock"))?;
    copies::require_complete(&root)?;
    Ok(Some(lease))
}

fn agent_running() -> Result<bool> {
    Ok(crate::launch::list(&workspace()?)
        .iter()
        .any(|run| run.state() == crate::launch::State::Running))
}

#[cfg(not(unix))]
fn wake(_: &Path, _: bool) -> Result<String> {
    bail!("hosted scheduling requires Linux")
}

#[cfg(unix)]
fn wake(dir: &Path, link: bool) -> Result<String> {
    use std::os::unix::{net::UnixStream, process::CommandExt};
    let socket = dir.join("control");
    let request = || -> Result<String> {
        let mut stream = UnixStream::connect(&socket)?;
        stream.set_read_timeout(Some(Duration::from_secs(4)))?;
        stream.write_all(if link { b"L" } else { b"P" })?;
        let mut reply = String::new();
        stream.take(1024).read_to_string(&mut reply)?;
        ensure!(!reply.is_empty(), "empty scheduler response");
        Ok(reply)
    };
    if let Ok(response) = request() {
        return Ok(response);
    }
    ensure!(
        std::env::var("VERIPORT_SCHEDULER_MANAGED").as_deref() != Ok("1"),
        "managed scheduler unavailable, check the service and its worker root"
    );
    // Only the winner of the singleton lock can bind a socket or run a queue.
    let mut cmd = crate::background_command(std::env::current_exe()?);
    let log = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(dir.join("scheduler.log"))?;
    cmd.args(["hosted", "serve"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .env_remove("SSH_CONNECTION")
        .env_remove("SSH_AUTH_SOCK")
        .env_remove("SSH_CLIENT");
    // SAFETY: setsid is async-signal-safe and does not allocate.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = cmd.spawn()?;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(80));
        if let Ok(response) = request() {
            return Ok(response);
        }
        let _ = child.try_wait();
    }
    bail!("the scheduler did not start, check the server scheduler.log")
}

#[cfg(unix)]
pub fn serve(dir: &Path, link: impl Fn() -> Result<String>) -> Result<()> {
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    let _alone = guard(&dir.join("service.lock"))?;
    let path = dir.join("control");
    if path.exists() {
        fs::remove_file(&path)?;
    }
    let socket = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    storage::atomic(&dir.join("pid"), std::process::id().to_string().as_bytes())?;
    let queue_dir = dir.to_owned();
    let worker = std::thread::spawn(move || queue::run(&queue_dir));
    socket.set_nonblocking(true)?;
    loop {
        if worker.is_finished() {
            bail!("scheduler queue exited")
        }
        match socket.accept() {
            Ok((mut stream, _)) => {
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut op = [0];
                if stream.read_exact(&mut op).is_ok() {
                    let value = if op == *b"L" { link()? } else { "ready".into() };
                    let _ = stream.write_all(value.as_bytes());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(60))
            }
            Err(e) => return Err(e.into()),
        }
    }
}
